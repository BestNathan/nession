use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use chrono::Utc;
use nession_coding_agent::{
    Availability, Binding, CancelOutcome, CancelTarget, CapabilityMode, Completeness,
    ConversationRef, Discovery, EnterMode, EnterOutcome, EnterTarget, ExitOutcome, Freshness,
    GuardedRuntime, HistoryScope, HistorySnapshot, MessageSnapshot, ObservationSource, Operation,
    ProcessPresence, Provider, ProviderCapability, ProviderDescriptor, Refusal, RuntimeActivity,
    RuntimeObservation, RuntimeRef, SessionRef, SubmitOutcome,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use crate::{
    native::{message, native_activity, require_idle, Thread, TurnPage},
    rpc::{Client, RpcError},
};

pub const VERSION: &str = "0.173.0";
const PROVIDER: &str = "codex";
const MAX_RUNTIMES: usize = 64;
const MAX_HISTORY_PAGES: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub id: String,
    pub pane: String,
    pub pid: u32,
}

#[derive(Clone, Debug)]
pub struct LaunchContext {
    pub session: SessionRef,
    pub instance: String,
    pub native_session_id: String,
    pub anchor: Window,
    pub cwd: String,
    pub binary: PathBuf,
}

#[async_trait]
pub trait Host: Send + Sync {
    async fn context(&self, target: &EnterTarget) -> Result<LaunchContext, Refusal>;

    async fn launch(
        &self,
        context: &LaunchContext,
        name: &str,
        args: Vec<String>,
    ) -> Result<Window, Refusal>;

    async fn exists(&self, context: &LaunchContext, window: &Window) -> Result<bool, Refusal>;
    async fn focus(&self, context: &LaunchContext, window: &Window) -> Result<(), Refusal>;

    /// Remove only this exact owned Window in the verified Session incarnation.
    async fn close(&self, context: &LaunchContext, window: &Window) -> Result<(), Refusal>;
}

pub struct CodexProvider {
    available: bool,
    host: Arc<dyn Host>,
    runtimes: Mutex<HashMap<String, Arc<Runtime>>>,
    capacity: Arc<Semaphore>,
}

struct Runtime {
    context: LaunchContext,
    reference: RuntimeRef,
    socket: PathBuf,
    _directory: TempDir,
    _permit: OwnedSemaphorePermit,
    server: Window,
    tui: Mutex<Option<Window>>,
    thread: Mutex<Option<String>>,
}

impl Runtime {
    fn scope(&self) -> HistoryScope {
        HistoryScope {
            agent_id: self.reference.target.agent_id.clone(),
            provider_id: PROVIDER.into(),
            storage_scope_id: self.reference.runtime_instance_id.clone(),
        }
    }

    fn conversation(&self, id: String) -> ConversationRef {
        ConversationRef {
            scope: self.scope(),
            provider_conversation_id: id,
        }
    }

    async fn client(&self) -> Result<Client, Refusal> {
        Client::connect(&self.socket).await.map_err(read_error)
    }
}

fn read_error(error: RpcError) -> Refusal {
    match error {
        RpcError::Unavailable | RpcError::Uncertain => Refusal::Unavailable,
        RpcError::Rejected(-32601) => Refusal::Unsupported,
        RpcError::Rejected(_) | RpcError::InvalidReply => Refusal::BackendError,
    }
}

impl CodexProvider {
    pub fn new(host: Arc<dyn Host>, available: bool) -> Self {
        Self {
            host,
            available,
            runtimes: Mutex::new(HashMap::new()),
            capacity: Arc::new(Semaphore::new(MAX_RUNTIMES)),
        }
    }

    async fn current_runtime(&self, session: &SessionRef) -> Option<Arc<Runtime>> {
        self.runtimes
            .lock()
            .await
            .get(&session.session)
            .filter(|runtime| &runtime.reference.target == session)
            .cloned()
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
            // The pinned TUI creates an ephemeral auxiliary thread to generate
            // a title for the first turn. Never confuse it with the user's thread.
            if thread.ephemeral && thread.source_kind.as_deref() == Some("thread_title") {
                continue;
            }
            if thread.ephemeral || selected.is_some() {
                return Err(Refusal::Conflict);
            }
            selected = Some(thread);
        }
        let Some(thread) = selected else {
            return Ok(None);
        };
        let mut bound = runtime.thread.lock().await;
        match bound.as_ref() {
            Some(previous) if previous != &thread.id => return Err(Refusal::Conflict),
            Some(_) => {}
            None => *bound = Some(thread.id.clone()),
        }
        Ok(Some(thread))
    }

    async fn guarded(
        &self,
        target: &GuardedRuntime,
    ) -> Result<(Arc<Runtime>, Client, Thread), Refusal> {
        let runtime = self
            .current_runtime(&target.runtime_ref.target)
            .await
            .ok_or(Refusal::NotFound)?;
        if runtime.reference != target.runtime_ref
            || !self.server_exists(&runtime).await?
            || self.tui_window(&runtime).await?.is_none()
        {
            return Err(Refusal::Conflict);
        }
        let mut client = runtime.client().await?;
        let thread = self
            .native_thread(&runtime, &mut client)
            .await?
            .ok_or(Refusal::Unavailable)?;
        if Some(runtime.conversation(thread.id.clone())) != target.expected_conversation_ref {
            return Err(Refusal::Conflict);
        }
        Ok((runtime, client, thread))
    }

    async fn history_runtime(
        &self,
        scope: &HistoryScope,
    ) -> Result<(Arc<Runtime>, String), Refusal> {
        let runtime = self
            .runtimes
            .lock()
            .await
            .values()
            .find(|runtime| runtime.scope() == *scope)
            .cloned()
            .ok_or(Refusal::Forbidden)?;
        if !self.server_exists(&runtime).await? {
            return Err(Refusal::Unavailable);
        }
        let id = runtime
            .thread
            .lock()
            .await
            .clone()
            .ok_or(Refusal::Unavailable)?;
        Ok((runtime, id))
    }

    async fn launch_server(&self, target: &EnterTarget) -> Result<Arc<Runtime>, Refusal> {
        let permit = match Arc::clone(&self.capacity).try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                self.reap_stopped().await;
                Arc::clone(&self.capacity)
                    .try_acquire_owned()
                    .map_err(|_| Refusal::Unavailable)?
            }
        };
        let context = self.host.context(target).await?;
        if context.session != target.session
            || context.instance != target.expected_session_instance_id
        {
            return Err(Refusal::Conflict);
        }
        let directory = tempfile::Builder::new()
            .prefix("nession-codex-")
            .tempdir_in(Path::new("/tmp"))
            .map_err(|_| Refusal::Unavailable)?;
        let socket = directory.path().join("app.sock");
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
            reference: RuntimeRef {
                target: target.session.clone(),
                session_instance_id: context.instance.clone(),
                runtime_instance_id: Uuid::new_v4().to_string(),
                provider_id: PROVIDER.into(),
            },
            context,
            socket,
            _directory: directory,
            _permit: permit,
            server,
            tui: Mutex::new(None),
            thread: Mutex::new(None),
        });
        self.runtimes
            .lock()
            .await
            .insert(target.session.session.clone(), Arc::clone(&runtime));
        Ok(runtime)
    }

    async fn launch_tui(&self, runtime: &Runtime, resume: Option<&str>) -> Result<(), Refusal> {
        let mut args = vec![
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
        if let Err(error) = self.host.focus(&runtime.context, &window).await {
            let _ = self.host.close(&runtime.context, &window).await;
            return Err(error);
        }
        Ok(())
    }

    async fn forget(&self, runtime: &Arc<Runtime>) {
        let mut runtimes = self.runtimes.lock().await;
        let session = &runtime.reference.target.session;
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
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if !self.server_exists(runtime).await? {
                    return Err(Refusal::Unavailable);
                }
                if let Ok(client) = runtime.client().await {
                    return Ok(client);
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .map_err(|_| Refusal::Unavailable)?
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

fn generation(value: &impl serde::Serialize) -> Result<String, Refusal> {
    let bytes = serde_json::to_vec(value).map_err(|_| Refusal::BackendError)?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

#[async_trait]
impl Provider for CodexProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        let availability = if self.available {
            Availability::Available
        } else {
            Availability::Unavailable
        };
        ProviderDescriptor {
            provider_id: PROVIDER.into(),
            display_name: "Codex".into(),
            // The executable is probed in the target Session on enter.
            detected_version: self.available.then(|| VERSION.to_owned()),
            availability,
            capabilities: [
                Operation::Status,
                Operation::Enter,
                Operation::Submit,
                Operation::Cancel,
                Operation::Exit,
                Operation::Conversations,
                Operation::Messages,
            ]
            .into_iter()
            .map(|operation| ProviderCapability {
                operation,
                mode: CapabilityMode::Native,
                availability,
                reason: Some(format!(
                    "Requires verified native Session and Codex {VERSION}"
                )),
            })
            .collect(),
        }
    }

    async fn status(&self, session: &SessionRef) -> Result<Discovery, Refusal> {
        let Some(runtime) = self.current_runtime(session).await else {
            return Ok(Discovery::Absent);
        };
        if !self.server_exists(&runtime).await? {
            return Ok(Discovery::Absent);
        }
        let alive = self.tui_window(&runtime).await?.is_some();
        let mut client = runtime.client().await?;
        let (activity, binding, native_turn_ref) =
            match self.native_thread(&runtime, &mut client).await {
                Ok(Some(thread)) => {
                    let activity = native_activity(&thread.status);
                    let turn =
                        if matches!(activity, RuntimeActivity::Busy | RuntimeActivity::Waiting) {
                            turn_page(&mut client, &thread.id, None, "desc")
                                .await
                                .ok()
                                .and_then(|page| {
                                    page.data
                                        .into_iter()
                                        .find(|turn| turn.status == "inProgress")
                                })
                                .map(|turn| turn.id)
                        } else {
                            None
                        };
                    (
                        activity,
                        Binding::Verified {
                            conversation_ref: runtime.conversation(thread.id),
                        },
                        turn,
                    )
                }
                Ok(None) => (RuntimeActivity::Unknown, Binding::Unbound, None),
                Err(Refusal::Conflict) => (RuntimeActivity::Unknown, Binding::Ambiguous, None),
                Err(error) => return Err(error),
            };
        Ok(Discovery::Present {
            observation: Box::new(RuntimeObservation {
                runtime_ref: runtime.reference.clone(),
                process: if alive {
                    ProcessPresence::Running
                } else {
                    ProcessPresence::NotRunning
                },
                activity,
                waiting_reason: None,
                native_turn_ref,
                binding,
                observed_at: Utc::now(),
                source: ObservationSource::Provider,
                freshness: Freshness::Current,
            }),
        })
    }

    async fn enter(&self, target: &EnterTarget) -> Result<EnterOutcome, Refusal> {
        let (runtime, resume) = match &target.mode {
            EnterMode::New => {
                if let Some(existing) = self.current_runtime(&target.session).await {
                    if self.server_exists(&existing).await? {
                        return Err(Refusal::Conflict);
                    }
                    self.forget(&existing).await;
                }
                (self.launch_server(target).await?, None)
            }
            EnterMode::Resume { conversation_ref } => {
                let (runtime, thread) = self.history_runtime(&conversation_ref.scope).await?;
                if runtime.reference.target != target.session
                    || runtime.reference.session_instance_id != target.expected_session_instance_id
                    || thread != conversation_ref.provider_conversation_id
                    || self.tui_window(&runtime).await?.is_some()
                {
                    return Err(Refusal::Conflict);
                }
                (runtime, Some(thread))
            }
        };
        let mut client = match self.wait_client(&runtime).await {
            Ok(client) => client,
            Err(error) => {
                // Before a new TUI is launched, the owned server is the only side effect.
                if resume.is_none()
                    && self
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
                if self.tui_window(&runtime).await?.is_none() {
                    return Err(Refusal::Unavailable);
                }
                if let Some(thread) = self.native_thread(&runtime, &mut client).await? {
                    return Ok(thread);
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await;
        match thread {
            Ok(Ok(thread)) => Ok(EnterOutcome::Entered {
                runtime_ref: Box::new(runtime.reference.clone()),
                conversation_ref: Some(runtime.conversation(thread.id)),
            }),
            Ok(Err(_)) => Ok(EnterOutcome::Indeterminate),
            Err(_) => Ok(EnterOutcome::Pending),
        }
    }

    async fn validate_submission(&self, _target: &GuardedRuntime) -> Result<(), Refusal> {
        // Rechecked on the actual App Server connection immediately before send.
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
        let (runtime, _, _) = self.guarded(target).await?;
        let window = self.tui_window(&runtime).await?.ok_or(Refusal::Conflict)?;
        if self.host.close(&runtime.context, &window).await.is_err() {
            return Ok(ExitOutcome::Indeterminate);
        }
        *runtime.tui.lock().await = None;
        Ok(ExitOutcome::Exited)
    }

    async fn conversations(&self, scope: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
        let (runtime, id) = self.history_runtime(scope).await?;
        let thread = read_thread(&mut runtime.client().await?, &id).await?;
        let items = vec![thread.summary(runtime.conversation(id))];
        Ok(HistorySnapshot {
            generation: generation(&items)?,
            items,
            completeness: Completeness::Complete,
        })
    }

    async fn messages(&self, conversation: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
        let (runtime, id) = self.history_runtime(&conversation.scope).await?;
        if id != conversation.provider_conversation_id {
            return Err(Refusal::Forbidden);
        }
        let mut client = runtime.client().await?;
        let thread = read_thread(&mut client, &id).await?;
        let updated_at = thread.updated_at;
        let mut items = Vec::new();
        let mut completeness = Completeness::Partial;
        let mut cursor = None;
        let mut omitted = false;
        for _ in 0..MAX_HISTORY_PAGES {
            let page = match turn_page(&mut client, &id, cursor.as_deref(), "asc").await {
                Ok(page) => page,
                Err(RpcError::Rejected(-32600)) if items.is_empty() => {
                    completeness = Completeness::Pending;
                    break;
                }
                Err(error) => return Err(read_error(error)),
            };
            for turn in page.data {
                for item in &turn.items {
                    if let Some(record) = message(&turn, item) {
                        items.push(record);
                    } else {
                        omitted = true;
                    }
                }
                if items.len() > 10_000 {
                    return Err(Refusal::BackendError);
                }
            }
            let Some(next) = page.next_cursor else {
                if !omitted {
                    completeness = Completeness::Complete;
                }
                break;
            };
            if cursor.as_ref() == Some(&next) {
                return Err(Refusal::BackendError);
            }
            cursor = Some(next);
        }
        if read_thread(&mut client, &id).await?.updated_at != updated_at {
            return Err(Refusal::StaleCursor);
        }
        let generation = generation(&(updated_at, completeness, &items))?;
        Ok(MessageSnapshot {
            generation,
            conversation: thread.summary(conversation.clone()),
            items,
            completeness,
        })
    }
}
