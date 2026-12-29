use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use async_trait::async_trait;
use chrono::Utc;
use nession_coding_agent::{
    Binding, CancelOutcome, CancelTarget, ConversationRef, DeliveryGuarantee, Discovery, EnterMode,
    EnterOutcome, EnterTarget, ExitOutcome, Freshness, GuardedRuntime, HistoryScope,
    HistorySnapshot, MessageSnapshot, NativePermissionSnapshot, ObservationSource, ProcessPresence,
    Provider, ProviderDescriptor, RecoveryHint, Refusal, RuntimeActivity, RuntimeControlMode,
    RuntimeControlOperation, RuntimeControlTransport, RuntimeObservation, RuntimeRef, SessionRef,
    SubmitOutcome,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};

use crate::{
    history,
    native::{native_activity, require_idle, Thread, TurnPage},
    rpc::{Client, RpcError},
    runtime_state::{self, CodexRuntimeRecord},
};

/// Structured lifecycle events forwarded to the Agent's `#5581` `SessionEventProducer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodexLifecycleEvent {
    BindingEstablished {
        conversation_id: String,
        reason: &'static str,
    },
    BindingRestored {
        conversation_id: String,
        reason: &'static str,
    },
    BindingInvalidated {
        conversation_id: Option<String>,
        reason: &'static str,
    },
    ExecutionCompleted {
        execution_ref: String,
    },
    ExecutionInterrupted {
        execution_ref: String,
        reason: &'static str,
    },
    ExecutionFailed {
        execution_ref: String,
        summary: String,
    },
    AttentionRequired {
        request_id: String,
        summary: String,
    },
    AttentionResolved,
}

#[derive(Debug, Default)]
struct CodexEventTracker {
    last_turn_ref: Option<String>,
    last_turn_terminal: Option<(String, String)>,
    attention_active: bool,
    waiting_on_approval: bool,
    approval_request_id: Option<String>,
    approval_started_at_ms: Option<i64>,
    last_thread_id: Option<String>,
}

const PROVIDER: &str = "codex";
const MAX_RUNTIMES: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub id: String,
    pub pane: String,
    pub pid: u32,
    pub start: (u64, u64),
}

#[derive(Clone, Debug)]
pub struct LaunchContext {
    pub session: SessionRef,
    pub instance: String,
    pub native_session_id: String,
    pub anchor: Window,
    pub cwd: String,
    pub binary: PathBuf,
    pub scope: HistoryScope,
}

/// One live Codex process observed in a Session Pane, optionally enriched with
/// authoritative read-only open rollout FD correlation (#5707).
#[derive(Debug, Clone)]
pub struct CodexObservedProcess {
    pub runtime_ref: RuntimeRef,
    pub binding: Binding,
    pub binding_reason: Option<String>,
    pub activity: RuntimeActivity,
    pub waiting_reason: Option<String>,
    pub native_turn_ref: Option<String>,
    pub source: ObservationSource,
}

#[async_trait]
pub trait Host: Send + Sync {
    async fn context(&self, target: &EnterTarget) -> Result<LaunchContext, Refusal>;
    async fn discover(&self, session: &SessionRef) -> Result<Vec<RuntimeRef>, Refusal>;
    /// Optional richer discovery carrying read-only verified manual binding
    /// and activity evidence. Defaults to unbound `ProcessProbe` entries.
    async fn discover_observed(
        &self,
        session: &SessionRef,
    ) -> Result<Vec<CodexObservedProcess>, Refusal> {
        Ok(self
            .discover(session)
            .await?
            .into_iter()
            .map(|runtime_ref| CodexObservedProcess {
                runtime_ref,
                binding: Binding::Unbound,
                binding_reason: Some("unsupported_manual_correlation".to_string()),
                activity: RuntimeActivity::Unknown,
                waiting_reason: None,
                native_turn_ref: None,
                source: ObservationSource::ProcessProbe,
            })
            .collect())
    }
    async fn history_root(&self, scope: &HistoryScope) -> Result<PathBuf, Refusal>;

    async fn verify_unowned(&self, conversation: &ConversationRef) -> Result<(), Refusal>;
    async fn verify_writer(
        &self,
        context: &LaunchContext,
        server: &Window,
        conversation: &ConversationRef,
    ) -> Result<(), Refusal>;
    async fn claim_thread(
        &self,
        context: &LaunchContext,
        server: &Window,
        conversation: &ConversationRef,
    ) -> Result<(), Refusal>;

    async fn launch(
        &self,
        context: &LaunchContext,
        name: &str,
        args: Vec<String>,
    ) -> Result<Window, Refusal>;

    async fn exists(&self, context: &LaunchContext, window: &Window) -> Result<bool, Refusal>;
    async fn startup_screen(
        &self,
        context: &LaunchContext,
        window: &Window,
    ) -> Result<String, Refusal>;
    async fn focus(&self, context: &LaunchContext, window: &Window) -> Result<(), Refusal>;

    /// Remove only this exact owned Window in the verified Session incarnation.
    async fn close(&self, context: &LaunchContext, window: &Window) -> Result<(), Refusal>;

    /// Optional durable directory for Codex App Server sockets and metadata
    /// (`$NESSION_HOME/agent/runtimes/codex`). Defaults to `None` (ephemeral `TempDir`).
    fn runtime_storage_dir(&self) -> Option<PathBuf> {
        None
    }

    /// Observe the current tmux Session incarnation ID without mutating state.
    async fn session_instance_id(&self, _session: &SessionRef) -> Result<Option<String>, Refusal> {
        Ok(None)
    }

    /// Verify that a persisted runtime record still belongs to a live owned
    /// Codex App Server (Session incarnation, anchor, server PID+start, marker,
    /// storage scope, and `0600` non-symlink socket containment).
    async fn verify_persisted_runtime(
        &self,
        _record: &CodexRuntimeRecord,
    ) -> Result<bool, Refusal> {
        Ok(false)
    }

    /// Optional lifecycle event hook forwarding structured runtime transitions
    /// to the Agent's `#5581` `SessionEventProducer`.
    fn on_lifecycle_event(
        &self,
        _session: &SessionRef,
        _session_instance_id: &str,
        _event: CodexLifecycleEvent,
    ) {
    }
}

pub struct CodexProvider {
    host: Arc<dyn Host>,
    runtimes: Mutex<HashMap<String, Arc<Runtime>>>,
    capacity: Arc<Semaphore>,
    history_capacity: Arc<Semaphore>,
    resume_admission: Mutex<()>,
}

enum SocketBacking {
    Durable { dir: PathBuf },
    Ephemeral(#[allow(dead_code)] TempDir),
}

enum ReattachOutcome {
    Attached(Arc<Runtime>),
    UnavailableButOwned,
    None,
}

struct Runtime {
    context: LaunchContext,
    socket: PathBuf,
    backing: SocketBacking,
    _permit: OwnedSemaphorePermit,
    server: Window,
    tui: Mutex<Option<Window>>,
    thread: Mutex<Option<String>>,
    claimed: AtomicBool,
    events: Mutex<CodexEventTracker>,
}

impl Runtime {
    fn conversation(&self, id: String) -> ConversationRef {
        ConversationRef {
            scope: self.context.scope.clone(),
            provider_conversation_id: id,
        }
    }

    async fn client(&self) -> Result<Client, Refusal> {
        Client::connect(&self.socket).await.map_err(read_error)
    }

    async fn snapshot_record(&self) -> CodexRuntimeRecord {
        CodexRuntimeRecord {
            schema_version: runtime_state::SCHEMA_VERSION,
            session: self.context.session.clone(),
            session_instance_id: self.context.instance.clone(),
            native_session_id: self.context.native_session_id.clone(),
            anchor: self.context.anchor.clone(),
            cwd: self.context.cwd.clone(),
            binary: self.context.binary.clone(),
            scope: self.context.scope.clone(),
            socket_path: self.socket.clone(),
            server: self.server.clone(),
            tui: self.tui.lock().await.clone(),
            thread_id: self.thread.lock().await.clone(),
            claimed: self.claimed.load(Ordering::Acquire),
            recorded_at_ms: Utc::now().timestamp_millis(),
        }
    }

    async fn persist(&self) {
        if let SocketBacking::Durable { ref dir } = self.backing {
            let record = self.snapshot_record().await;
            let _ = runtime_state::write_record(dir, &record);
        }
    }
}

fn read_error(error: RpcError) -> Refusal {
    match error {
        RpcError::Unavailable | RpcError::Uncertain => Refusal::Unavailable,
        RpcError::Rejected(-32601, _) => Refusal::Unsupported,
        RpcError::Rejected(_, _) | RpcError::InvalidReply => Refusal::BackendError,
    }
}

impl CodexProvider {
    pub fn new(host: Arc<dyn Host>) -> Self {
        Self {
            host,
            runtimes: Mutex::new(HashMap::new()),
            capacity: Arc::new(Semaphore::new(MAX_RUNTIMES)),
            history_capacity: Arc::new(Semaphore::new(8)),
            resume_admission: Mutex::new(()),
        }
    }

    async fn current_runtime(&self, session: &SessionRef) -> Option<Arc<Runtime>> {
        self.runtimes
            .lock()
            .await
            .get(&session.session)
            .filter(|runtime| &runtime.context.session == session)
            .cloned()
    }

    /// Reattach to a surviving durable Codex App Server after Agent restart.
    async fn try_reattach(&self, session: &SessionRef) -> ReattachOutcome {
        if let Some(runtime) = self.current_runtime(session).await {
            return ReattachOutcome::Attached(runtime);
        }
        let Some(dir) = self.host.runtime_storage_dir() else {
            return ReattachOutcome::None;
        };
        let Ok(Some(instance_id)) = self.host.session_instance_id(session).await else {
            return ReattachOutcome::None;
        };
        let Some(record) = runtime_state::read_record(&dir, session, &instance_id) else {
            return ReattachOutcome::None;
        };
        match self.host.verify_persisted_runtime(&record).await {
            Ok(true) => {}
            Ok(false) => {
                runtime_state::delete_record_and_socket(&dir, &session.session, &instance_id);
                return ReattachOutcome::None;
            }
            Err(_) => return ReattachOutcome::UnavailableButOwned,
        }
        let mut client = match Client::connect_raw(&record.socket_path).await {
            Ok(client) => client,
            Err(_) => return ReattachOutcome::UnavailableButOwned,
        };
        if client.verify_capabilities().await.is_err() {
            return ReattachOutcome::UnavailableButOwned;
        }
        let permit = match Arc::clone(&self.capacity).try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                self.reap_stopped().await;
                match Arc::clone(&self.capacity).try_acquire_owned() {
                    Ok(permit) => permit,
                    Err(_) => return ReattachOutcome::UnavailableButOwned,
                }
            }
        };
        let runtime = Arc::new(Runtime {
            context: LaunchContext {
                session: record.session,
                instance: record.session_instance_id,
                native_session_id: record.native_session_id,
                anchor: record.anchor,
                cwd: record.cwd,
                binary: record.binary,
                scope: record.scope,
            },
            socket: record.socket_path,
            backing: SocketBacking::Durable { dir },
            _permit: permit,
            server: record.server,
            tui: Mutex::new(record.tui),
            thread: Mutex::new(record.thread_id),
            claimed: AtomicBool::new(record.claimed),
            events: Mutex::new(CodexEventTracker::default()),
        });
        let mut runtimes = self.runtimes.lock().await;
        if let Some(existing) = runtimes
            .get(&session.session)
            .filter(|r| &r.context.session == session)
        {
            return ReattachOutcome::Attached(Arc::clone(existing));
        }
        runtimes.insert(session.session.clone(), Arc::clone(&runtime));
        ReattachOutcome::Attached(runtime)
    }

    /// Sweep dead persisted Codex records and orphan dead Unix sockets.
    /// Never removes sockets whose liveness cannot be disproved.
    pub async fn cleanup_stale_runtimes(&self) -> usize {
        let Some(dir) = self.host.runtime_storage_dir() else {
            return 0;
        };
        let mut removed = 0usize;
        for record in runtime_state::list_records_in(&dir) {
            if matches!(self.host.verify_persisted_runtime(&record).await, Ok(false)) {
                runtime_state::delete_record_and_socket(
                    &dir,
                    &record.session.session,
                    &record.session_instance_id,
                );
                removed += 1;
            }
        }
        removed + runtime_state::cleanup_orphan_sockets_in(&dir)
    }

    async fn server_exists(&self, runtime: &Runtime) -> Result<bool, Refusal> {
        self.host.exists(&runtime.context, &runtime.server).await
    }

    async fn tui_window(&self, runtime: &Runtime) -> Result<Option<Window>, Refusal> {
        let window = runtime.tui.lock().await.clone();
        match window {
            Some(window) if self.host.exists(&runtime.context, &window).await? => Ok(Some(window)),
            _ => Ok(None),
        }
    }

    async fn native_thread(
        &self,
        runtime: &Runtime,
        client: &mut Client,
    ) -> Result<Option<Thread>, Refusal> {
        let result = client
            .call("thread/loaded/list", json!({"limit": 8}))
            .await
            .map_err(read_error)?;
        if result
            .get("nextCursor")
            .is_some_and(|value| !value.is_null())
        {
            return Err(Refusal::Conflict);
        }
        let ids = result
            .get("data")
            .and_then(Value::as_array)
            .ok_or(Refusal::BackendError)?;
        let mut selected = None;
        for id in ids {
            let thread = read_thread(client, id.as_str().ok_or(Refusal::BackendError)?).await?;
            // The native TUI can create an ephemeral auxiliary thread to generate
            // a title for the first turn. Never confuse it with the user's thread.
            if thread.ephemeral && thread.source_kind.as_deref() == Some("thread_title") {
                continue;
            }
            if thread.ephemeral || selected.is_some() {
                return Err(Refusal::Conflict);
            }
            selected = Some(thread);
        }
        let Some(mut thread) = selected else {
            return Ok(None);
        };
        // codex-cli >= 0.180.0 can return status "notLoaded" from thread/read
        // for a thread that is already listed in thread/loaded/list, both before
        // the first user turn (unmaterialized, -32600 "not materialized yet")
        // and after a turn completes. Confirm idleness via thread/turns/list;
        // fail closed if any turn is inProgress or another error occurs.
        if thread.status.get("type").and_then(Value::as_str) == Some("notLoaded") {
            match turn_page(client, &thread.id, None, "desc").await {
                Ok(page) if !page.data.iter().any(|turn| turn.status == "inProgress") => {
                    thread.status = json!({"type": "idle"});
                }
                Err(RpcError::Rejected(-32600, ref message))
                    if message.contains("not materialized yet") =>
                {
                    thread.status = json!({"type": "idle"});
                }
                _ => {}
            }
        }
        let mut changed = false;
        let mut bound = runtime.thread.lock().await;
        match bound.as_ref() {
            Some(previous) if previous != &thread.id => return Err(Refusal::Conflict),
            Some(_) => {}
            None => {
                *bound = Some(thread.id.clone());
                changed = true;
            }
        }
        drop(bound);
        if changed {
            runtime.persist().await;
        }
        Ok(Some(thread))
    }

    async fn guarded(
        &self,
        target: &GuardedRuntime,
    ) -> Result<(Arc<Runtime>, Client, Thread), Refusal> {
        let session = &target.runtime_ref.target;
        let observed = self.host.discover(session).await?;
        if observed.as_slice() != std::slice::from_ref(&target.runtime_ref) {
            return Err(Refusal::Conflict);
        }
        let runtime = match self.try_reattach(session).await {
            ReattachOutcome::Attached(runtime) => runtime,
            ReattachOutcome::UnavailableButOwned => return Err(Refusal::Unavailable),
            ReattachOutcome::None => return Err(Refusal::Unsupported),
        };
        let window = self
            .tui_window(&runtime)
            .await?
            .ok_or(Refusal::Unsupported)?;
        if runtime_reference(
            session,
            &runtime.context.instance,
            &window.pane,
            window.pid,
            window.start,
        ) != target.runtime_ref
            || !self.server_exists(&runtime).await?
        {
            return Err(Refusal::Conflict);
        }
        let mut client = runtime.client().await?;
        let thread = self
            .native_thread(&runtime, &mut client)
            .await?
            .ok_or(Refusal::Unavailable)?;
        let conversation = runtime.conversation(thread.id.clone());
        if target.expected_conversation_ref.as_ref() != Some(&conversation) {
            return Err(Refusal::Conflict);
        }
        // Enter may have timed out before the TUI loaded its thread. Complete
        // the durable claim only under mutation admission, after matching the
        // caller's exact runtime and conversation. Never replace another claim.
        if !runtime.claimed.load(Ordering::Acquire) {
            let _restore = self
                .resume_admission
                .try_lock()
                .map_err(|_| Refusal::Conflict)?;
            self.host
                .claim_thread(&runtime.context, &runtime.server, &conversation)
                .await?;
            runtime.claimed.store(true, Ordering::Release);
            runtime.persist().await;
        }
        self.host
            .verify_writer(&runtime.context, &runtime.server, &conversation)
            .await?;
        Ok((runtime, client, thread))
    }

    async fn launch_server(
        &self,
        context: LaunchContext,
        resume: Option<String>,
    ) -> Result<Arc<Runtime>, Refusal> {
        let permit = match Arc::clone(&self.capacity).try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                self.reap_stopped().await;
                Arc::clone(&self.capacity)
                    .try_acquire_owned()
                    .map_err(|_| Refusal::Unavailable)?
            }
        };
        let (socket, backing) = if let Some(dir) = self.host.runtime_storage_dir() {
            let sock =
                runtime_state::socket_path_in(&dir, &context.session.session, &context.instance)
                    .map_err(|_| Refusal::Unavailable)?;
            // Caller already verified no live server owns this incarnation; clear
            // any leftover dead socket before binding the new App Server.
            if sock.exists() && std::os::unix::net::UnixStream::connect(&sock).is_err() {
                runtime_state::delete_record_and_socket(
                    &dir,
                    &context.session.session,
                    &context.instance,
                );
            }
            (sock, SocketBacking::Durable { dir })
        } else {
            let directory = tempfile::Builder::new()
                .prefix("nession-codex-")
                .tempdir_in(Path::new("/tmp"))
                .map_err(|_| Refusal::Unavailable)?;
            let sock = directory.path().join("app.sock");
            (sock, SocketBacking::Ephemeral(directory))
        };
        let server = self
            .host
            .launch(
                &context,
                "nession-codex-runtime",
                vec![
                    "app-server".into(),
                    "--listen".into(),
                    format!("unix://{}", socket.display()),
                ],
            )
            .await?;
        let runtime = Arc::new(Runtime {
            context,
            socket,
            backing,
            _permit: permit,
            server,
            tui: Mutex::new(None),
            thread: Mutex::new(resume),
            claimed: AtomicBool::new(false),
            events: Mutex::new(CodexEventTracker::default()),
        });
        runtime.persist().await;
        self.runtimes.lock().await.insert(
            runtime.context.session.session.clone(),
            Arc::clone(&runtime),
        );
        Ok(runtime)
    }

    async fn launch_tui(&self, runtime: &Runtime, resume: Option<&str>) -> Result<(), Refusal> {
        let mut args = vec![
            "-c".into(),
            "check_for_update_on_startup=false".into(),
            "--remote".into(),
            format!("unix://{}", runtime.socket.display()),
        ];
        if let Some(thread) = resume {
            args.extend(["resume".into(), thread.into()]);
        }
        let window = self
            .host
            .launch(&runtime.context, "nession-codex-tui", args)
            .await?;
        *runtime.tui.lock().await = Some(window.clone());
        runtime.persist().await;
        if let Err(error) = self.host.focus(&runtime.context, &window).await {
            let _ = self.host.close(&runtime.context, &window).await;
            return Err(error);
        }
        Ok(())
    }

    async fn forget(&self, runtime: &Arc<Runtime>) {
        if let SocketBacking::Durable { ref dir } = runtime.backing {
            runtime_state::delete_record_and_socket(
                dir,
                &runtime.context.session.session,
                &runtime.context.instance,
            );
        }
        let mut runtimes = self.runtimes.lock().await;
        let session = &runtime.context.session.session;
        if runtimes
            .get(session)
            .is_some_and(|current| Arc::ptr_eq(current, runtime))
        {
            runtimes.remove(session);
        }
    }

    async fn reap_stopped(&self) {
        let snapshot: Vec<_> = self.runtimes.lock().await.values().cloned().collect();
        // Never interpret an unavailable tmux snapshot as a stopped runtime.
        for runtime in snapshot {
            if matches!(self.server_exists(&runtime).await, Ok(false)) {
                self.forget(&runtime).await;
            }
        }
    }

    async fn wait_client(&self, runtime: &Runtime) -> Result<Client, Refusal> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if !self.server_exists(runtime).await? {
                    return Err(Refusal::Unavailable);
                }
                match Client::connect_raw(&runtime.socket).await {
                    Ok(mut client) => match client.verify_capabilities().await {
                        Ok(()) => {
                            if let SocketBacking::Durable { ref dir } = runtime.backing {
                                runtime_state::tighten_socket_permissions(dir, &runtime.socket)
                                    .map_err(|_| Refusal::Unavailable)?;
                            }
                            return Ok(client);
                        }
                        Err(RpcError::Rejected(-32601, _) | RpcError::InvalidReply) => {
                            return Err(Refusal::Unsupported);
                        }
                        Err(RpcError::Unavailable | RpcError::Uncertain) => {}
                        Err(error) => return Err(read_error(error)),
                    },
                    Err(RpcError::Rejected(-32601, _) | RpcError::InvalidReply) => {
                        return Err(Refusal::Unsupported);
                    }
                    Err(RpcError::Unavailable | RpcError::Uncertain) => {}
                    Err(error) => return Err(read_error(error)),
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .map_err(|_| Refusal::Unavailable)?
    }

    async fn verified_live_conversation_cwd(
        &self,
        conversation: &ConversationRef,
    ) -> Result<Option<String>, Refusal> {
        let candidates: Vec<Arc<Runtime>> = self
            .runtimes
            .lock()
            .await
            .values()
            .filter(|runtime| runtime.context.scope == conversation.scope)
            .cloned()
            .collect();
        for runtime in candidates {
            if !self.server_exists(&runtime).await? {
                continue;
            }
            if self.tui_window(&runtime).await?.is_none() {
                continue;
            }
            let Ok(mut client) = runtime.client().await else {
                continue;
            };
            if let Ok(Some(thread)) = self.native_thread(&runtime, &mut client).await {
                if thread.id == conversation.provider_conversation_id {
                    return Ok(Some(runtime.context.cwd.clone()));
                }
            }
        }
        Ok(None)
    }
}

async fn read_thread(client: &mut Client, id: &str) -> Result<Thread, Refusal> {
    let value = client
        .call("thread/read", json!({"threadId": id}))
        .await
        .map_err(read_error)?;
    let thread: Thread =
        serde_json::from_value(value.get("thread").cloned().ok_or(Refusal::BackendError)?)
            .map_err(|_| Refusal::BackendError)?;
    if thread.id != id {
        return Err(Refusal::Conflict);
    }
    Ok(thread)
}

async fn turn_page(
    client: &mut Client,
    id: &str,
    cursor: Option<&str>,
    direction: &str,
) -> Result<TurnPage, RpcError> {
    let value = client
        .call(
            "thread/turns/list",
            json!({
                "threadId": id, "cursor": cursor, "limit": 20,
                "itemsView": "full", "sortDirection": direction,
            }),
        )
        .await?;
    serde_json::from_value(value).map_err(|_| RpcError::InvalidReply)
}

pub fn runtime_reference(
    target: &SessionRef,
    instance: &str,
    pane: &str,
    pid: u32,
    start: (u64, u64),
) -> RuntimeRef {
    let evidence = format!("{instance}:{pane}:{pid}:{}:{}", start.0, start.1);
    RuntimeRef {
        target: target.clone(),
        session_instance_id: instance.into(),
        runtime_instance_id: format!("{:x}", Sha256::digest(evidence.as_bytes())),
        provider_id: PROVIDER.into(),
    }
}

fn observed_process_observation(proc_obs: CodexObservedProcess) -> RuntimeObservation {
    let last_verified_conversation_ref = match &proc_obs.binding {
        Binding::Verified { conversation_ref } => Some(conversation_ref.clone()),
        _ => None,
    };
    RuntimeObservation {
        runtime_ref: proc_obs.runtime_ref,
        process: ProcessPresence::Running,
        activity: proc_obs.activity,
        waiting_reason: proc_obs.waiting_reason,
        native_turn_ref: proc_obs.native_turn_ref,
        binding: proc_obs.binding,
        observed_at: Utc::now(),
        source: proc_obs.source,
        freshness: Freshness::Current,
        control_mode: Some(RuntimeControlMode::ObservationOnly),
        recovery_hint: Some(RecoveryHint::None),
        control_transport: Some(RuntimeControlTransport::ObservationOnly),
        delivery_guarantee: Some(DeliveryGuarantee::None),
        binding_reason: proc_obs.binding_reason,
        last_verified_conversation_ref,
    }
}

#[async_trait]
impl Provider for CodexProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            provider_id: PROVIDER.into(),
            display_name: "Codex".into(),
        }
    }

    async fn status(&self, session: &SessionRef) -> Result<Discovery, Refusal> {
        let mut observations = match self.host.discover_observed(session).await {
            Ok(entries) => entries
                .into_iter()
                .map(observed_process_observation)
                .collect::<Vec<_>>(),
            Err(Refusal::NotFound) => return Ok(Discovery::Absent),
            Err(_) => return Ok(Discovery::Unknown),
        };
        if observations.len() > 1 {
            return Ok(Discovery::Ambiguous { observations });
        }
        let Some(mut observation) = observations.pop() else {
            return Ok(Discovery::Absent);
        };
        let runtime = match self.try_reattach(session).await {
            ReattachOutcome::Attached(runtime) => runtime,
            ReattachOutcome::UnavailableButOwned => {
                observation.recovery_hint = Some(RecoveryHint::ReattachAvailable);
                observation.binding_reason = Some("reattach_available".to_string());
                return Ok(Discovery::Present {
                    observation: Box::new(observation),
                });
            }
            ReattachOutcome::None => {
                return Ok(Discovery::Present {
                    observation: Box::new(observation),
                });
            }
        };
        let window = self.tui_window(&runtime).await?;
        let managed = window.as_ref().is_some_and(|window| {
            runtime_reference(
                session,
                &runtime.context.instance,
                &window.pane,
                window.pid,
                window.start,
            ) == observation.runtime_ref
        });
        if !managed || !self.server_exists(&runtime).await? {
            return Ok(Discovery::Present {
                observation: Box::new(observation),
            });
        }
        let Ok(mut client) = runtime.client().await else {
            return Ok(Discovery::Present {
                observation: Box::new(observation),
            });
        };
        let (activity, binding, native_turn_ref, recovery_hint) = match self
            .native_thread(&runtime, &mut client)
            .await
        {
            Ok(Some(thread)) => {
                let activity = native_activity(&thread.status);
                let waiting_on_approval = thread
                    .status
                    .get("activeFlags")
                    .and_then(Value::as_array)
                    .is_some_and(|flags| {
                        flags
                            .iter()
                            .any(|flag| flag.as_str() == Some("waitingOnApproval"))
                    });
                let waiting_on_user = thread
                    .status
                    .get("activeFlags")
                    .and_then(Value::as_array)
                    .is_some_and(|flags| {
                        flags
                            .iter()
                            .any(|flag| flag.as_str() == Some("waitingOnUserInput"))
                    });
                let is_attention = waiting_on_approval || waiting_on_user;
                let latest_turn = turn_page(&mut client, &thread.id, None, "desc")
                    .await
                    .ok()
                    .and_then(|page| page.data.into_iter().next());
                let active_turn_ref = latest_turn
                    .as_ref()
                    .filter(|t| t.status == "inProgress")
                    .map(|t| t.id.clone());
                let mut emitted = Vec::new();
                {
                    let mut tracker = runtime.events.lock().await;
                    if tracker.last_thread_id.as_deref() != Some(thread.id.as_str()) {
                        let prev = tracker.last_thread_id.replace(thread.id.clone());
                        if let Some(prev_id) = prev {
                            emitted.push(CodexLifecycleEvent::BindingInvalidated {
                                conversation_id: Some(prev_id),
                                reason: "thread_switched",
                            });
                            emitted.push(CodexLifecycleEvent::BindingRestored {
                                conversation_id: thread.id.clone(),
                                reason: "thread_switched",
                            });
                        }
                    }
                    if let Some(t) = latest_turn.as_ref() {
                        if t.status == "inProgress" {
                            tracker.last_turn_ref = Some(t.id.clone());
                        } else if matches!(
                            t.status.as_str(),
                            "completed" | "interrupted" | "failed"
                        ) {
                            let marker = (t.id.clone(), t.status.clone());
                            if tracker.last_turn_terminal.as_ref() != Some(&marker) {
                                tracker.last_turn_terminal = Some(marker);
                                let event = match t.status.as_str() {
                                    "completed" => CodexLifecycleEvent::ExecutionCompleted {
                                        execution_ref: t.id.clone(),
                                    },
                                    "interrupted" => CodexLifecycleEvent::ExecutionInterrupted {
                                        execution_ref: t.id.clone(),
                                        reason: "codex_turn_interrupted",
                                    },
                                    _ => CodexLifecycleEvent::ExecutionFailed {
                                        execution_ref: t.id.clone(),
                                        summary: "codex turn failed".to_string(),
                                    },
                                };
                                emitted.push(event);
                            }
                        }
                    }
                    tracker.waiting_on_approval = waiting_on_approval;
                    if waiting_on_approval {
                        let req_id = active_turn_ref.clone().unwrap_or_else(|| thread.id.clone());
                        if tracker.approval_request_id.as_deref() != Some(req_id.as_str()) {
                            tracker.approval_request_id = Some(req_id);
                            tracker.approval_started_at_ms = Some(Utc::now().timestamp_millis());
                        }
                    } else {
                        tracker.approval_request_id = None;
                        tracker.approval_started_at_ms = None;
                    }
                    if is_attention && !tracker.attention_active {
                        tracker.attention_active = true;
                        let reason_label = if waiting_on_approval {
                            "permission_required"
                        } else {
                            "user_input_required"
                        };
                        emitted.push(CodexLifecycleEvent::AttentionRequired {
                            request_id: active_turn_ref
                                .clone()
                                .unwrap_or_else(|| format!("codex:{reason_label}")),
                            summary: format!("Codex requires attention ({reason_label})"),
                        });
                    } else if !is_attention && tracker.attention_active {
                        tracker.attention_active = false;
                        emitted.push(CodexLifecycleEvent::AttentionResolved);
                    }
                }
                for event in emitted {
                    self.host.on_lifecycle_event(
                        &runtime.context.session,
                        &runtime.context.instance,
                        event,
                    );
                }
                let hint = if waiting_on_approval {
                    RecoveryHint::ResolvePermission
                } else {
                    RecoveryHint::None
                };
                (
                    activity,
                    Binding::Verified {
                        conversation_ref: runtime.conversation(thread.id),
                    },
                    active_turn_ref,
                    hint,
                )
            }
            Ok(None) => {
                let screen = match window.as_ref() {
                    Some(window) => self
                        .host
                        .startup_screen(&runtime.context, window)
                        .await
                        .ok(),
                    None => None,
                };
                observation.waiting_reason =
                    Some(crate::native::startup_reason(screen.as_deref()).into());
                (
                    RuntimeActivity::Waiting,
                    Binding::Unbound,
                    None,
                    RecoveryHint::ResolveStartupPrompt,
                )
            }
            Err(Refusal::Conflict) => (
                RuntimeActivity::Unknown,
                Binding::Ambiguous,
                None,
                RecoveryHint::None,
            ),
            Err(_) => (
                RuntimeActivity::Unknown,
                Binding::Stale,
                None,
                RecoveryHint::None,
            ),
        };
        observation.last_verified_conversation_ref = match &binding {
            Binding::Verified { conversation_ref } => Some(conversation_ref.clone()),
            _ => observation.last_verified_conversation_ref,
        };
        observation.binding_reason = match &binding {
            Binding::Verified { .. } => None,
            Binding::Unbound => observation
                .waiting_reason
                .clone()
                .or_else(|| Some("pre_first_turn".to_string())),
            Binding::Ambiguous => Some("multiple_candidates".to_string()),
            Binding::Stale => Some("stale_process_evidence".to_string()),
            Binding::Unsupported => Some("unsupported_mode".to_string()),
        };
        observation.activity = activity;
        observation.binding = binding;
        observation.native_turn_ref = native_turn_ref;
        observation.source = ObservationSource::Provider;
        observation.control_mode = Some(RuntimeControlMode::NativeManaged);
        observation.recovery_hint = Some(recovery_hint);
        observation.control_transport = Some(RuntimeControlTransport::NativeAppServer);
        observation.delivery_guarantee = Some(DeliveryGuarantee::NativeRpcAck);
        Ok(Discovery::Present {
            observation: Box::new(observation),
        })
    }

    async fn enter(&self, target: &EnterTarget) -> Result<EnterOutcome, Refusal> {
        if target
            .control_transport
            .is_some_and(|t| t != nession_coding_agent::RuntimeControlTransport::NativeAppServer)
        {
            return Err(Refusal::Unsupported);
        }
        if !self.host.discover(&target.session).await?.is_empty() {
            return Err(Refusal::Conflict);
        }
        if let Some(existing) = self.current_runtime(&target.session).await {
            if self.server_exists(&existing).await? {
                return Err(Refusal::Conflict);
            }
            self.forget(&existing).await;
        }
        let context = self.host.context(target).await?;
        if context.session != target.session
            || context.instance != target.expected_session_instance_id
        {
            return Err(Refusal::Conflict);
        }
        // Serialize exact restores while they acquire native writer ownership.
        // A new thread receives its identity from Codex and cannot claim an
        // existing ID through this path.
        let _restore = if matches!(target.mode, EnterMode::Resume { .. }) {
            Some(
                self.resume_admission
                    .try_lock()
                    .map_err(|_| Refusal::Conflict)?,
            )
        } else {
            None
        };
        let resume = match &target.mode {
            EnterMode::New => None,
            EnterMode::Resume { conversation_ref } => {
                if conversation_ref.scope != context.scope {
                    return Err(Refusal::Forbidden);
                }
                self.messages(conversation_ref).await?;
                self.host.verify_unowned(conversation_ref).await?;
                let runtimes: Vec<_> = self
                    .runtimes
                    .lock()
                    .await
                    .values()
                    .filter(|runtime| runtime.context.scope == conversation_ref.scope)
                    .cloned()
                    .collect();
                for runtime in runtimes {
                    let owns_thread = runtime.thread.lock().await.as_ref()
                        == Some(&conversation_ref.provider_conversation_id);
                    if owns_thread && self.server_exists(&runtime).await? {
                        return Err(Refusal::Conflict);
                    }
                }
                Some(conversation_ref.provider_conversation_id.clone())
            }
        };
        let runtime = self.launch_server(context, resume.clone()).await?;
        if let EnterMode::Resume { conversation_ref } = &target.mode {
            if let Err(error) = self
                .host
                .claim_thread(&runtime.context, &runtime.server, conversation_ref)
                .await
            {
                if self
                    .host
                    .close(&runtime.context, &runtime.server)
                    .await
                    .is_ok()
                {
                    self.forget(&runtime).await;
                    return Err(error);
                }
                return Ok(EnterOutcome::Indeterminate);
            }
        }
        if resume.is_some() {
            runtime.claimed.store(true, Ordering::Release);
            runtime.persist().await;
        }
        let mut client = match self.wait_client(&runtime).await {
            Ok(client) => client,
            Err(error) => {
                // Before a new TUI is launched, the owned server is the only side effect.
                if self
                    .host
                    .close(&runtime.context, &runtime.server)
                    .await
                    .is_ok()
                {
                    self.forget(&runtime).await;
                }
                return Err(error);
            }
        };
        if let Err(error) = self.launch_tui(&runtime, resume.as_deref()).await {
            // A failed native create may have reached tmux. Report ambiguity
            // and keep the known server fenced for observation.
            return Ok(match error {
                Refusal::Conflict | Refusal::Unsupported => EnterOutcome::Pending,
                _ => EnterOutcome::Indeterminate,
            });
        }
        let thread = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let window = self
                    .tui_window(&runtime)
                    .await?
                    .ok_or(Refusal::Unavailable)?;
                if let Some(thread) = self.native_thread(&runtime, &mut client).await? {
                    if resume
                        .as_deref()
                        .is_some_and(|expected| expected != thread.id)
                    {
                        return Err(Refusal::Conflict);
                    }
                    let reference = runtime_reference(
                        &target.session,
                        &runtime.context.instance,
                        &window.pane,
                        window.pid,
                        window.start,
                    );
                    return Ok((thread, reference));
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await;
        match thread {
            Ok(Ok((thread, reference))) => {
                let conversation = runtime.conversation(thread.id);
                let _new_claim = if resume.is_none() {
                    match self.resume_admission.try_lock() {
                        Ok(guard) => Some(guard),
                        Err(_) => return Ok(EnterOutcome::Pending),
                    }
                } else {
                    None
                };
                if self
                    .host
                    .claim_thread(&runtime.context, &runtime.server, &conversation)
                    .await
                    .is_err()
                {
                    return Ok(EnterOutcome::Indeterminate);
                }
                runtime.claimed.store(true, Ordering::Release);
                runtime.persist().await;
                Ok(EnterOutcome::Entered {
                    runtime_ref: Box::new(reference),
                    conversation_ref: Some(conversation),
                })
            }
            Ok(Err(_)) => Ok(EnterOutcome::Indeterminate),
            Err(_) => Ok(EnterOutcome::Pending),
        }
    }

    async fn control_capability(
        &self,
        observation: &RuntimeObservation,
        _operation: RuntimeControlOperation,
    ) -> Result<(), Refusal> {
        let session = &observation.runtime_ref.target;
        let runtime = match self.try_reattach(session).await {
            ReattachOutcome::Attached(runtime) => runtime,
            ReattachOutcome::UnavailableButOwned => return Err(Refusal::Unavailable),
            ReattachOutcome::None => return Err(Refusal::Unsupported),
        };
        let Some(window) = self.tui_window(&runtime).await? else {
            return Err(Refusal::Unsupported);
        };
        if runtime_reference(
            session,
            &runtime.context.instance,
            &window.pane,
            window.pid,
            window.start,
        ) != observation.runtime_ref
        {
            return Err(Refusal::Unsupported);
        }
        Ok(())
    }

    async fn submit(&self, target: &GuardedRuntime, prompt: &str) -> SubmitOutcome {
        let (runtime, mut client, thread) = match self.guarded(target).await {
            Ok(observed) => observed,
            Err(reason) => return SubmitOutcome::RefusedBeforeSend { reason },
        };
        if let Err(reason) = require_idle(&thread.status) {
            return SubmitOutcome::RefusedBeforeSend { reason };
        }
        // This observation is not atomic against input from the native TUI.
        let reply = client
            .call(
                "turn/start",
                json!({
                    "threadId": thread.id,
                    "input": [{"type": "text", "text": prompt, "text_elements": []}],
                }),
            )
            .await;
        match reply
            .ok()
            .and_then(|value| value.get("turn")?.get("id")?.as_str().map(str::to_owned))
        {
            Some(native_turn_ref) if !native_turn_ref.is_empty() => SubmitOutcome::Accepted {
                conversation_ref: runtime.conversation(thread.id),
                native_turn_ref: Some(native_turn_ref),
            },
            _ => SubmitOutcome::Indeterminate,
        }
    }

    async fn cancel(&self, target: &CancelTarget) -> Result<CancelOutcome, Refusal> {
        let (_, mut client, thread) = self.guarded(&target.target).await?;
        let expected = target
            .expected_native_turn_ref
            .as_deref()
            .ok_or(Refusal::Conflict)?;
        let turns = turn_page(&mut client, &thread.id, None, "desc")
            .await
            .map_err(read_error)?;
        if !turns
            .data
            .iter()
            .any(|turn| turn.id == expected && turn.status == "inProgress")
        {
            return Err(Refusal::Conflict);
        }
        let outcome = client
            .call(
                "turn/interrupt",
                json!({"threadId": thread.id, "turnId": expected}),
            )
            .await;
        Ok(if outcome.is_ok() {
            CancelOutcome::Requested
        } else {
            CancelOutcome::Indeterminate
        })
    }

    async fn exit(&self, target: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
        let (runtime, _, thread) = self.guarded(target).await?;
        require_idle(&thread.status)?;
        let window = self.tui_window(&runtime).await?.ok_or(Refusal::Conflict)?;
        if self.host.close(&runtime.context, &window).await.is_err() {
            return Ok(ExitOutcome::Indeterminate);
        }
        *runtime.tui.lock().await = None;
        if self
            .host
            .close(&runtime.context, &runtime.server)
            .await
            .is_err()
        {
            return Ok(ExitOutcome::Indeterminate);
        }
        self.forget(&runtime).await;
        Ok(ExitOutcome::Exited)
    }

    async fn conversations(&self, scope: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
        let permit = self
            .history_capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| Refusal::Unavailable)?;
        let root = self.host.history_root(scope).await?;
        let scope = scope.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            history::conversations(&root, &scope)
        })
        .await
        .map_err(|_| Refusal::Unavailable)?
    }

    async fn messages(&self, conversation: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
        let permit = self
            .history_capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| Refusal::Unavailable)?;
        let root = self.host.history_root(&conversation.scope).await?;
        let conv_for_scan = conversation.clone();
        let disk_result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            history::messages(&root, &conv_for_scan)
        })
        .await
        .map_err(|_| Refusal::Unavailable)?;

        match disk_result {
            Ok(snapshot) => Ok(snapshot),
            Err(Refusal::NotFound) => {
                if let Some(cwd) = self.verified_live_conversation_cwd(conversation).await? {
                    history::empty_live_messages(conversation, Some(cwd))
                } else {
                    Err(Refusal::NotFound)
                }
            }
            Err(other) => Err(other),
        }
    }

    async fn canonical_conversations(
        &self,
        scope: &HistoryScope,
    ) -> Result<nession_coding_agent::read_pagination::CanonicalHistorySnapshot, Refusal> {
        let permit = self
            .history_capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| Refusal::Unavailable)?;
        let root = self.host.history_root(scope).await?;
        let scope = scope.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            history::list_canonical_conversations(&root, &scope)
        })
        .await
        .map_err(|_| Refusal::Unavailable)?
    }

    async fn canonical_messages(
        &self,
        conversation: &ConversationRef,
    ) -> Result<nession_coding_agent::read_pagination::CanonicalMessageSnapshot, Refusal> {
        let permit = self
            .history_capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| Refusal::Unavailable)?;
        let root = self.host.history_root(&conversation.scope).await?;
        let conv_for_scan = conversation.clone();
        let disk_result = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            history::read_canonical_messages(&root, &conv_for_scan)
        })
        .await
        .map_err(|_| Refusal::Unavailable)?;

        match disk_result {
            Ok(snapshot) => Ok(snapshot),
            Err(Refusal::NotFound) => {
                if let Some(cwd) = self.verified_live_conversation_cwd(conversation).await? {
                    history::empty_live_canonical_messages(conversation, Some(cwd))
                } else {
                    Err(Refusal::NotFound)
                }
            }
            Err(other) => Err(other),
        }
    }

    /// Honestly report Codex App Server approval waits as read-only terminal
    /// fallback because this App Server path does not expose structured remote
    /// approval choices (#5755). `respond_permission` stays `Unsupported`.
    async fn pending_permissions(
        &self,
        session: &SessionRef,
    ) -> Result<Vec<NativePermissionSnapshot>, Refusal> {
        let Some(runtime) = self.current_runtime(session).await else {
            return Ok(Vec::new());
        };
        let (waiting, req_id, created_at_ms, thread_id, turn_ref) = {
            let tracker = runtime.events.lock().await;
            (
                tracker.waiting_on_approval,
                tracker.approval_request_id.clone(),
                tracker
                    .approval_started_at_ms
                    .unwrap_or_else(|| Utc::now().timestamp_millis()),
                tracker.last_thread_id.clone(),
                tracker.last_turn_ref.clone(),
            )
        };
        if !waiting {
            return Ok(Vec::new());
        }
        let tui = runtime.tui.lock().await.clone();
        let Some(tui) = tui else {
            return Ok(Vec::new());
        };
        let rt_ref = runtime_reference(
            &runtime.context.session,
            &runtime.context.instance,
            &tui.pane,
            tui.pid,
            tui.start,
        );
        let key_suffix = req_id
            .or_else(|| thread_id.clone())
            .unwrap_or_else(|| runtime.context.native_session_id.clone());
        Ok(vec![NativePermissionSnapshot {
            native_key: format!("codex:approval:{key_suffix}"),
            runtime_instance_id: rt_ref.runtime_instance_id,
            conversation_ref: thread_id.map(|id| runtime.conversation(id)),
            turn_ref,
            action_kind: "native_terminal_prompt".to_string(),
            action_description: "Approval required in Codex Terminal".to_string(),
            parameters: Vec::new(),
            choices: Vec::new(),
            created_at_ms,
            expires_at_ms: None,
            read_only_fallback: true,
            native_detail_summary: Some(
                "Codex App Server does not expose structured remote approval choices on this path. Return to Terminal to review and decide."
                    .to_string(),
            ),
            has_interactive_terminal: true,
        }])
    }
}
