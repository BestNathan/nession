//! Native Session execution boundary for the Codex provider.

use std::{
    ffi::{OsStr, OsString},
    io::{Read, Write},
    os::unix::ffi::{OsStrExt, OsStringExt},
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
use nession_codex::{
    runtime_reference, runtime_state, CodexLifecycleEvent, CodexObservedProcess, CodexProvider,
    CodexRuntimeRecord, Host, LaunchContext, Window,
};
#[cfg(test)]
use nession_coding_agent::Provider;
use nession_coding_agent::{
    ConversationRef, EnterTarget, HistoryScope, HistoryScopeResolver, HistorySelector,
    ObservationSource, Refusal, RuntimeActivity, RuntimeRef, SessionRef,
};
use nession_protocol::contracts::{
    sandbox::v1::SandboxContextStatus,
    session::v1::{SessionAttentionReason, SessionAttentionSeverity, SessionEventSourceKind},
};
use nession_tmux::ops::{NewWindow, PaneSummary};
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest, Sha256};

use crate::{
    session::{
        events::{NativeWorkloadObservation, SessionEventProducer},
        process_discovery::{open_file_paths, process_start, ProcessTable},
    },
    tmux::manager::SessionManager,
};

#[doc(hidden)]
pub const RUNTIME_OPTION: &str = "@nession_codex_runtime";
const RUNTIME_WINDOW: &str = "nession-codex-runtime";

#[doc(hidden)]
pub fn window_marker(window: &Window) -> String {
    format!(
        "{}:{}:{}:{}",
        window.id, window.pid, window.start.0, window.start.1
    )
}

fn owns_marker(marker: &str, window: &Window) -> bool {
    let identity = window_marker(window);
    marker == identity
        || marker
            .strip_prefix(&identity)
            .is_some_and(|suffix| suffix.starts_with(':'))
}

fn thread_marker(conversation: &ConversationRef) -> String {
    let mut digest = Sha256::new();
    digest.update(conversation.scope.storage_scope_id.as_bytes());
    digest.update(b"\0");
    digest.update(conversation.provider_conversation_id.as_bytes());
    format!("{:x}", digest.finalize())
}

pub(crate) fn integration(
    tmux: Arc<SessionManager>,
    version: Option<String>,
    event_producer: Option<Arc<SessionEventProducer>>,
) -> (Arc<CodexProvider>, Arc<dyn HistoryScopeResolver>) {
    let key = nession_common::paths::agent_dir()
        .ok()
        .and_then(|dir| load_or_create_scope_key(&dir.join("codex-scope-key")).ok());
    let runtimes_dir = nession_common::paths::agent_codex_runtimes_dir().ok();
    let version = version
        .map(|raw| raw.trim().to_string())
        .filter(|trimmed| !trimmed.is_empty());
    let host = Arc::new(CodexSessionHost {
        tmux,
        scope_key: key,
        version,
        runtimes_dir,
        event_producer,
    });
    (Arc::new(CodexProvider::new(host.clone())), host)
}

/// Construct a hermetic Codex provider + history resolver pointing at caller-owned
/// isolated paths (used by native integration tests without touching `~/.nession`
/// or `~/.codex`).
pub fn integration_with_paths(
    tmux: Arc<SessionManager>,
    scope_key_path: &Path,
    runtimes_dir: PathBuf,
    version: Option<String>,
    event_producer: Option<Arc<SessionEventProducer>>,
) -> (Arc<CodexProvider>, Arc<dyn HistoryScopeResolver>) {
    let key = load_or_create_scope_key(scope_key_path).ok();
    let version = version
        .map(|raw| raw.trim().to_string())
        .filter(|trimmed| !trimmed.is_empty());
    let host = Arc::new(CodexSessionHost {
        tmux,
        scope_key: key,
        version,
        runtimes_dir: Some(runtimes_dir),
        event_producer,
    });
    (Arc::new(CodexProvider::new(host.clone())), host)
}

pub(crate) fn is_codex_executable(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(OsStr::to_str),
        Some(
            "codex"
                | "codex.exe"
                | "codex-real"
                | "codex-cli"
                | "codex-x86_64-unknown-linux-musl"
                | "codex-aarch64-unknown-linux-musl"
                | "codex-aarch64-apple-darwin"
                | "codex-x86_64-apple-darwin"
        )
    )
}

#[doc(hidden)]
pub struct CodexSessionHost {
    tmux: Arc<SessionManager>,
    scope_key: Option<Aes256SivAead>,
    version: Option<String>,
    runtimes_dir: Option<PathBuf>,
    event_producer: Option<Arc<SessionEventProducer>>,
}

fn uid() -> u32 {
    // SAFETY: geteuid reads the current process credentials.
    unsafe { libc::geteuid() }
}

fn codex_home(home: Option<PathBuf>, configured: Option<PathBuf>) -> Result<PathBuf, Refusal> {
    let path = configured
        .or_else(|| home.map(|home| home.join(".codex")))
        .ok_or(Refusal::Unavailable)?;
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(Refusal::Forbidden);
    }
    // Reject symlinked storage instead of accepting a different namespace.
    // Missing roots are valid for a new CLI invocation.
    if let Ok(resolved) = path.canonicalize() {
        if resolved != path {
            return Err(Refusal::Forbidden);
        }
    }
    Ok(path)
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

// SIV supports deterministic authenticated encryption. Equal authorized
// roots under one Agent and OS user produce equal opaque scope IDs.
const SCOPE_NONCE: [u8; 16] = [0; 16];
const MAX_ROOT_BYTES: usize = 4096;

fn scope_aad(agent: &str) -> Vec<u8> {
    let mut aad = b"nession codex native storage v1\0".to_vec();
    aad.extend(uid().to_be_bytes());
    aad.extend(agent.as_bytes());
    aad
}

fn resolve_codex(path: &OsStr, cwd: &Path) -> Option<PathBuf> {
    std::env::split_paths(path).find_map(|dir| {
        let candidate = cwd.join(dir).join("codex");
        let candidate = candidate.canonicalize().ok()?;
        let metadata = candidate.metadata().ok()?;
        (metadata.is_file() && metadata.permissions().mode() & 0o111 != 0).then_some(candidate)
    })
}

#[doc(hidden)]
pub fn window_of(pane: &PaneSummary) -> Option<Window> {
    if pane.window_linked {
        return None;
    }
    observed_window(pane)
}

fn observed_window(pane: &PaneSummary) -> Option<Window> {
    let pid = pane.pane_pid?;
    Some(Window {
        id: pane.window_id.clone(),
        pane: pane.pane_id.clone(),
        pid,
        start: process_start(pid)?,
    })
}

impl CodexSessionHost {
    #[doc(hidden)]
    pub fn new(tmux: Arc<SessionManager>, scope_key: Option<Aes256SivAead>) -> Self {
        Self {
            tmux,
            scope_key,
            version: None,
            runtimes_dir: None,
            event_producer: None,
        }
    }

    #[doc(hidden)]
    pub fn with_runtimes_dir(mut self, dir: PathBuf) -> Self {
        self.runtimes_dir = Some(dir);
        self
    }

    async fn verify_version(&self, context: &LaunchContext) -> Result<(), Refusal> {
        use tokio::io::AsyncReadExt;
        let Some(expected) = &self.version else {
            return Ok(());
        };
        let ops = self.tmux.tmux_dep().ops();
        let path = ops
            .inherited_environment(&context.native_session_id, "PATH")
            .await
            .map_err(|_| Refusal::Unavailable)?
            .ok_or(Refusal::Unavailable)?;
        let root = self.session_home(&context.native_session_id).await?;
        if self.scope_for(&context.session.agent_id, &root)? != context.scope {
            return Err(Refusal::Conflict);
        }
        let home = ops
            .inherited_environment(&context.native_session_id, "HOME")
            .await
            .map_err(|_| Refusal::Unavailable)?;
        let mut command = tokio::process::Command::new(&context.binary); // not-tmux: resolved Codex CLI version probe
        command
            .env_clear()
            .env("PATH", path)
            .env("CODEX_HOME", root)
            .arg("--version")
            .current_dir(&context.cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        if let Some(home) = home {
            command.env("HOME", home);
        }
        let mut child = command.spawn().map_err(|_| Refusal::Unavailable)?;
        let output = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            let mut bytes = Vec::new();
            child
                .stdout
                .take()
                .ok_or(Refusal::Unavailable)?
                .take(256)
                .read_to_end(&mut bytes)
                .await
                .map_err(|_| Refusal::Unavailable)?;
            let status = child.wait().await.map_err(|_| Refusal::Unavailable)?;
            if !status.success() || bytes.len() == 256 {
                return Err(Refusal::Unavailable);
            }
            Ok(bytes)
        })
        .await
        .map_err(|_| Refusal::Unavailable)??;
        if std::str::from_utf8(&output).ok().map(str::trim)
            != Some(format!("codex-cli {expected}").as_str())
        {
            tracing::warn!(expected_version = %expected, "managed Codex version mismatch");
            return Err(Refusal::Unsupported);
        }
        Ok(())
    }

    #[doc(hidden)]
    pub fn scope_for(&self, agent: &str, root: &Path) -> Result<HistoryScope, Refusal> {
        let path = root.as_os_str().as_bytes();
        if path.len() > MAX_ROOT_BYTES {
            return Err(Refusal::Unsupported);
        }
        let sealed = self
            .scope_key
            .as_ref()
            .ok_or(Refusal::Unavailable)?
            .encrypt(
                &Nonce::from(SCOPE_NONCE),
                Payload {
                    msg: path,
                    aad: &scope_aad(agent),
                },
            )
            .map_err(|_| Refusal::BackendError)?;
        Ok(HistoryScope {
            agent_id: agent.into(),
            provider_id: "codex".into(),
            storage_scope_id: URL_SAFE_NO_PAD.encode(sealed),
        })
    }

    fn verify_user(&self) -> Result<(), Refusal> {
        let socket =
            std::fs::symlink_metadata(self.tmux.socket_path()).map_err(|_| Refusal::Unavailable)?;
        if !socket.file_type().is_socket() || socket.uid() != uid() {
            return Err(Refusal::Forbidden);
        }
        Ok(())
    }

    #[doc(hidden)]
    pub async fn native_session(
        &self,
        session: &SessionRef,
    ) -> Result<(String, String, Vec<PaneSummary>), Refusal> {
        let panes = self.panes().await?;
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

    async fn session_home(&self, session: &str) -> Result<PathBuf, Refusal> {
        let ops = self.tmux.tmux_dep().ops();
        let home = ops
            .inherited_environment(session, "HOME")
            .await
            .map_err(|_| Refusal::Unavailable)?;
        let configured = ops
            .inherited_environment(session, "CODEX_HOME")
            .await
            .map_err(|_| Refusal::Unavailable)?;
        codex_home(home.map(PathBuf::from), configured.map(PathBuf::from))
    }

    async fn native_home(&self, session: &SessionRef) -> Result<PathBuf, Refusal> {
        let (native, instance, _) = self.native_session(session).await?;
        let sandbox = self
            .tmux
            .observed_sandbox_context(&session.session)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        if sandbox.status != SandboxContextStatus::Outside || !sandbox.sandbox_panes.is_empty() {
            return Err(Refusal::Unsupported);
        }
        if sandbox.scope.session_instance_id.as_deref() != Some(&instance) {
            return Err(Refusal::Conflict);
        }
        self.session_home(&native).await
    }

    fn default_home(&self) -> Result<PathBuf, Refusal> {
        codex_home(
            std::env::var_os("HOME").map(PathBuf::from),
            std::env::var_os("CODEX_HOME").map(PathBuf::from),
        )
    }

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
        self.verify_user()?;
        let ops = self.tmux.tmux_dep().ops();
        let path = ops
            .inherited_environment(&pane.session_id, "PATH")
            .await
            .map_err(|_| Refusal::Unavailable)?
            .ok_or(Refusal::NotFound)?;
        let binary = resolve_codex(OsStr::new(&path), Path::new(&cwd)).ok_or(Refusal::NotFound)?;
        let root = self.session_home(&pane.session_id).await?;
        let scope = self.scope_for(&target.session.agent_id, &root)?;
        let context = LaunchContext {
            session: target.session.clone(),
            instance: target.expected_session_instance_id.clone(),
            native_session_id: pane.session_id.clone(),
            anchor,
            cwd,
            binary,
            scope,
        };
        if !self.same_session(&context, &panes).await? {
            return Err(Refusal::Conflict);
        }
        Ok(context)
    }

    async fn discover(&self, session: &SessionRef) -> Result<Vec<RuntimeRef>, Refusal> {
        let (native, instance, panes) = self.native_session(session).await?;
        let marker = self
            .tmux
            .tmux_dep()
            .ops()
            .show_option(&native, RUNTIME_OPTION)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        let result = tokio::task::spawn_blocking({
            let session = session.clone();
            let instance = instance.clone();
            move || {
                let processes = ProcessTable::observe().ok_or(Refusal::Unavailable)?;
                let mut found = Vec::new();
                for pane in panes {
                    let window = window_of(&pane).ok_or(Refusal::Unavailable)?;
                    if marker
                        .as_deref()
                        .is_some_and(|value| owns_marker(value, &window))
                    {
                        continue;
                    }
                    let foreground = processes
                        .pane_executables(window.pid)
                        .ok_or(Refusal::Unavailable)?;
                    if process_start(window.pid) != Some(window.start) {
                        return Err(Refusal::Conflict);
                    }
                    let matched = foreground
                        .into_iter()
                        .filter(|process| is_codex_executable(&process.path))
                        .collect();
                    for process in processes.collapse_pane_descendants(matched) {
                        found.push(runtime_reference(
                            &session,
                            &instance,
                            &window.pane,
                            process.pid,
                            process.start,
                        ));
                    }
                }
                Ok(found)
            }
        })
        .await
        .map_err(|_| Refusal::Unavailable)??;
        let (current_native, current_instance, _) = self.native_session(session).await?;
        if current_native != native || current_instance != instance {
            return Err(Refusal::Conflict);
        }
        Ok(result)
    }

    async fn discover_observed(
        &self,
        session: &SessionRef,
    ) -> Result<Vec<CodexObservedProcess>, Refusal> {
        let (native, instance, panes) = self.native_session(session).await?;
        let marker = self
            .tmux
            .tmux_dep()
            .ops()
            .show_option(&native, RUNTIME_OPTION)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        let authorized_root = self.session_home(&native).await.ok();
        let authorized_scope = authorized_root
            .as_deref()
            .and_then(|root| self.scope_for(&session.agent_id, root).ok());

        let result = tokio::task::spawn_blocking({
            let session = session.clone();
            let instance = instance.clone();
            move || {
                let processes = ProcessTable::observe().ok_or(Refusal::Unavailable)?;
                let mut found = Vec::new();
                for pane in panes {
                    let window = window_of(&pane).ok_or(Refusal::Unavailable)?;
                    if marker
                        .as_deref()
                        .is_some_and(|value| owns_marker(value, &window))
                    {
                        continue;
                    }
                    let foreground = processes
                        .pane_executables(window.pid)
                        .ok_or(Refusal::Unavailable)?;
                    if process_start(window.pid) != Some(window.start) {
                        return Err(Refusal::Conflict);
                    }
                    let matched = foreground
                        .into_iter()
                        .filter(|process| is_codex_executable(&process.path))
                        .collect();
                    for process in processes.collapse_pane_descendants(matched) {
                        let runtime_ref = runtime_reference(
                            &session,
                            &instance,
                            &window.pane,
                            process.pid,
                            process.start,
                        );
                        // Read-only open rollout FD correlation: strictly contained
                        // under authorized CODEX_HOME/sessions/ with verified header.
                        let mut obs = CodexObservedProcess {
                            runtime_ref,
                            binding: nession_coding_agent::Binding::Unbound,
                            binding_reason: Some("unsupported_manual_correlation".to_string()),
                            activity: RuntimeActivity::Unknown,
                            waiting_reason: None,
                            native_turn_ref: None,
                            source: ObservationSource::ProcessProbe,
                        };
                        if let (Some(root), Some(scope)) =
                            (authorized_root.as_deref(), authorized_scope.as_ref())
                        {
                            let mut verified = Vec::new();
                            let mut seen_ids = std::collections::BTreeSet::new();
                            for path in open_file_paths(process.pid) {
                                if let Some(rollout) =
                                    nession_codex::verify_rollout_and_tail(root, &path)
                                {
                                    if seen_ids.insert(rollout.conversation_id.clone()) {
                                        verified.push(rollout);
                                    }
                                }
                            }
                            match verified.len() {
                                1 => {
                                    let rollout = verified.remove(0);
                                    obs.binding = nession_coding_agent::Binding::Verified {
                                        conversation_ref: ConversationRef {
                                            scope: scope.clone(),
                                            provider_conversation_id: rollout.conversation_id,
                                        },
                                    };
                                    obs.binding_reason = None;
                                    obs.activity = rollout.activity;
                                    obs.native_turn_ref = rollout.active_turn_ref;
                                    obs.source = ObservationSource::Provider;
                                }
                                n if n > 1 => {
                                    obs.binding = nession_coding_agent::Binding::Ambiguous;
                                    obs.binding_reason = Some("multiple_candidates".to_string());
                                }
                                _ => {}
                            }
                        } else {
                            obs.binding_reason = Some("storage_scope_unavailable".to_string());
                        }
                        found.push(obs);
                    }
                }
                Ok(found)
            }
        })
        .await
        .map_err(|_| Refusal::Unavailable)??;

        let (current_native, current_instance, _) = self.native_session(session).await?;
        if current_native != native || current_instance != instance {
            return Err(Refusal::Conflict);
        }
        Ok(result)
    }

    async fn history_root(&self, scope: &HistoryScope) -> Result<PathBuf, Refusal> {
        if scope.provider_id != "codex" || scope.storage_scope_id.len() > 2 * MAX_ROOT_BYTES {
            return Err(Refusal::Forbidden);
        }
        let sealed = URL_SAFE_NO_PAD
            .decode(&scope.storage_scope_id)
            .map_err(|_| Refusal::Forbidden)?;
        let path = self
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
        let root = codex_home(None, Some(PathBuf::from(OsString::from_vec(path))))?;
        if self.scope_for(&scope.agent_id, &root)? != *scope {
            return Err(Refusal::Forbidden);
        }
        Ok(root)
    }

    async fn verify_unowned(&self, conversation: &ConversationRef) -> Result<(), Refusal> {
        self.verify_user()?;
        let claim = thread_marker(conversation);
        let ops = self.tmux.tmux_dep().ops();
        let claimed = ops
            .list_session_option(RUNTIME_OPTION)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        let panes = self.panes().await?;
        for (session, marker) in claimed {
            let Some((identity, current)) = marker.rsplit_once(':') else {
                continue;
            };
            if current != claim {
                continue;
            }
            let Some((window, _)) = identity.split_once(':') else {
                continue;
            };
            if panes
                .iter()
                .filter(|pane| pane.session_id == session && pane.window_id == window)
                .filter_map(observed_window)
                .any(|observed| owns_marker(&marker, &observed))
            {
                return Err(Refusal::Conflict);
            }
        }
        Ok(())
    }

    async fn verify_writer(
        &self,
        context: &LaunchContext,
        server: &Window,
        conversation: &ConversationRef,
    ) -> Result<(), Refusal> {
        if conversation.scope != context.scope || !self.exists(context, server).await? {
            return Err(Refusal::Conflict);
        }
        let marker = self
            .tmux
            .tmux_dep()
            .ops()
            .show_option(&context.native_session_id, RUNTIME_OPTION)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        let expected = format!("{}:{}", window_marker(server), thread_marker(conversation));
        if marker.as_deref() != Some(expected.as_str()) {
            return Err(Refusal::Conflict);
        }
        Ok(())
    }

    async fn claim_thread(
        &self,
        context: &LaunchContext,
        server: &Window,
        conversation: &ConversationRef,
    ) -> Result<(), Refusal> {
        if conversation.scope != context.scope || !self.exists(context, server).await? {
            return Err(Refusal::Conflict);
        }
        let ops = self.tmux.tmux_dep().ops();
        let marker = ops
            .show_option(&context.native_session_id, RUNTIME_OPTION)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        let identity = window_marker(server);
        let claim = format!("{identity}:{}", thread_marker(conversation));
        match marker.as_deref() {
            Some(current) if current == claim => Ok(()),
            Some(current) if current == identity => {
                self.verify_unowned(conversation).await?;
                ops.set_option(&context.native_session_id, RUNTIME_OPTION, &claim)
                    .await
                    .map_err(|_| Refusal::Unavailable)
            }
            _ => Err(Refusal::Conflict),
        }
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
        self.verify_version(context).await?;
        let panes = self.panes().await?;
        if !self.same_session(context, &panes).await?
            || !Self::owns_window(context, &panes, &context.anchor)
        {
            return Err(Refusal::Conflict);
        }
        let ops = self.tmux.tmux_dep().ops();
        if name == RUNTIME_WINDOW {
            let root = self.session_home(&context.native_session_id).await?;
            if self.scope_for(&context.session.agent_id, &root)? != context.scope {
                return Err(Refusal::Conflict);
            }
            let marker = ops
                .show_option(&context.native_session_id, RUNTIME_OPTION)
                .await
                .map_err(|_| Refusal::Unavailable)?;
            if let Some(marker) = marker.filter(|value| value != "released") {
                let previous = marker.split_once(':').ok_or(Refusal::Conflict)?.0;
                if !previous.starts_with('@') || panes.iter().any(|pane| pane.window_id == previous)
                {
                    return Err(Refusal::Conflict);
                }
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
        let pid = launched.pane_pid.ok_or(Refusal::Unavailable)?;
        let window = Window {
            id: launched.window_id,
            pane: launched.pane_id,
            pid,
            start: process_start(pid).ok_or(Refusal::Unavailable)?,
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

    async fn startup_screen(
        &self,
        context: &LaunchContext,
        window: &Window,
    ) -> Result<String, Refusal> {
        if !self.exists(context, window).await? {
            return Err(Refusal::Conflict);
        }
        let screen = self
            .tmux
            .tmux_dep()
            .ops()
            .capture_pane_observing(&window.pane, 0)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        if !self.exists(context, window).await? {
            return Err(Refusal::Conflict);
        }
        Ok(nession_common::startup_log::strip_ansi(
            &String::from_utf8_lossy(&screen.unwrap_or_default()),
        ))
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
        let runtime = ops
            .show_option(&context.native_session_id, RUNTIME_OPTION)
            .await
            .map_err(|_| Refusal::Unavailable)?
            .as_deref()
            .is_some_and(|value| owns_marker(value, window));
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

    fn runtime_storage_dir(&self) -> Option<PathBuf> {
        self.runtimes_dir.clone()
    }

    async fn session_instance_id(&self, session: &SessionRef) -> Result<Option<String>, Refusal> {
        match self.native_session(session).await {
            Ok((_, instance, _)) => Ok(Some(instance)),
            Err(Refusal::NotFound) => Ok(None),
            Err(err) => Err(err),
        }
    }

    async fn verify_persisted_runtime(&self, record: &CodexRuntimeRecord) -> Result<bool, Refusal> {
        let Some(ref dir) = self.runtimes_dir else {
            return Ok(false);
        };
        if !runtime_state::verify_socket_file(dir, &record.socket_path) {
            return Ok(false);
        }
        let context = LaunchContext {
            session: record.session.clone(),
            instance: record.session_instance_id.clone(),
            native_session_id: record.native_session_id.clone(),
            anchor: record.anchor.clone(),
            cwd: record.cwd.clone(),
            binary: record.binary.clone(),
            scope: record.scope.clone(),
        };
        let panes = self.panes().await?;
        if !self.same_session(&context, &panes).await?
            || !Self::owns_window(&context, &panes, &context.anchor)
            || !Self::owns_window(&context, &panes, &record.server)
        {
            return Ok(false);
        }
        let marker = self
            .tmux
            .tmux_dep()
            .ops()
            .show_option(&context.native_session_id, RUNTIME_OPTION)
            .await
            .map_err(|_| Refusal::Unavailable)?;
        if !marker
            .as_deref()
            .is_some_and(|value| owns_marker(value, &record.server))
        {
            return Ok(false);
        }
        let root = match self.session_home(&context.native_session_id).await {
            Ok(root) => root,
            Err(_) => return Ok(false),
        };
        Ok(self.scope_for(&context.session.agent_id, &root)? == context.scope)
    }

    fn on_lifecycle_event(
        &self,
        session: &SessionRef,
        session_instance_id: &str,
        event: CodexLifecycleEvent,
    ) {
        let Some(producer) = self.event_producer.as_ref() else {
            return;
        };
        let now_ms = chrono::Utc::now().timestamp_millis();
        match event {
            CodexLifecycleEvent::BindingEstablished {
                conversation_id,
                reason,
            } => {
                let _ = producer.observe_binding_established(
                    &session.session,
                    session_instance_id,
                    "codex",
                    Some(&conversation_id),
                    Some(reason),
                    now_ms,
                );
            }
            CodexLifecycleEvent::BindingRestored {
                conversation_id,
                reason,
            } => {
                let _ = producer.observe_binding_restored(
                    &session.session,
                    session_instance_id,
                    "codex",
                    Some(&conversation_id),
                    Some(reason),
                    now_ms,
                );
            }
            CodexLifecycleEvent::BindingInvalidated {
                conversation_id,
                reason,
            } => {
                let _ = producer.observe_binding_invalidated(
                    &session.session,
                    session_instance_id,
                    "codex",
                    conversation_id.as_deref(),
                    Some(reason),
                    now_ms,
                );
            }
            CodexLifecycleEvent::ExecutionCompleted { execution_ref } => {
                let _ = producer.observe_execution_completed(
                    &session.session,
                    session_instance_id,
                    "codex",
                    &execution_ref,
                    None,
                    None,
                    now_ms,
                );
            }
            CodexLifecycleEvent::ExecutionInterrupted {
                execution_ref,
                reason,
            } => {
                let _ = producer.observe_execution_interrupted(
                    &session.session,
                    session_instance_id,
                    "codex",
                    &execution_ref,
                    Some(reason),
                    None,
                    None,
                    now_ms,
                );
            }
            CodexLifecycleEvent::ExecutionFailed {
                execution_ref,
                summary,
            } => {
                producer.observe_native_workload(
                    &session.session,
                    session_instance_id,
                    NativeWorkloadObservation::Failed {
                        source_kind: SessionEventSourceKind::Provider,
                        provider_id: Some("codex".to_string()),
                        execution_ref: Some(execution_ref),
                        summary,
                    },
                    now_ms,
                );
            }
            CodexLifecycleEvent::AttentionRequired {
                request_id,
                summary,
            } => {
                producer.observe_native_workload(
                    &session.session,
                    session_instance_id,
                    NativeWorkloadObservation::HumanBlocker {
                        source_kind: SessionEventSourceKind::Provider,
                        provider_id: "codex".to_string(),
                        blocker_key: format!("codex:perm:{request_id}"),
                        reason: SessionAttentionReason::Approval,
                        severity: SessionAttentionSeverity::Urgent,
                        title: "Codex requires attention".to_string(),
                        summary,
                        reference: Some(request_id),
                        execution_ref: None,
                    },
                    now_ms,
                );
            }
            CodexLifecycleEvent::AttentionResolved => {
                producer.observe_native_workload(
                    &session.session,
                    session_instance_id,
                    NativeWorkloadObservation::Idle {
                        source_kind: SessionEventSourceKind::Provider,
                        provider_id: Some("codex".to_string()),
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
impl HistoryScopeResolver for CodexSessionHost {
    async fn resolve(
        &self,
        agent: &str,
        provider: &str,
        selector: HistorySelector<'_>,
    ) -> Result<HistoryScope, Refusal> {
        if provider != "codex" {
            return Err(Refusal::Unsupported);
        }
        match selector {
            HistorySelector::Default => self.scope_for(agent, &self.default_home()?),
            HistorySelector::Session(session) => {
                if session.agent_id != agent {
                    return Err(Refusal::Forbidden);
                }
                self.scope_for(agent, &self.native_home(session).await?)
            }
            HistorySelector::Explicit(id) => {
                let scope = HistoryScope {
                    agent_id: agent.into(),
                    provider_id: provider.into(),
                    storage_scope_id: id.into(),
                };
                self.history_root(&scope).await?;
                Ok(scope)
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn emit_event_for_test(
    tmux: &Arc<SessionManager>,
    producer: Arc<SessionEventProducer>,
    session: &SessionRef,
    session_instance_id: &str,
    event: CodexLifecycleEvent,
) {
    let host = CodexSessionHost {
        tmux: Arc::clone(tmux),
        scope_key: None,
        version: None,
        runtimes_dir: None,
        event_producer: Some(producer),
    };
    host.on_lifecycle_event(session, session_instance_id, event);
}

#[cfg(test)]
mod tests;
