//! Cross-crate integration tests for #5882.
//!
//! Exercises real `nession-server` `WebSocketServer`, real `nession-agent`
//! `ServerClient`, real `ExtensionRegistry` (encoding the canonical
//! `server.agent.command-response` `{ request_id, command, result }` envelope),
//! real `CodingAgentExtension`/`CodingAgentEndpoint`, and an isolated private
//! tmux socket across:
//!
//! - `ClaudeCode` (`"claude-code"` wire -> `"claude"` runtime) + `ManagedAcp`
//! - `ClaudeCode` (`"claude-code"` wire -> `"claude"` runtime) + `InteractiveTui`
//! - `Agy` (`"agy"`) + `ManagedAcp`
//! - `Agy` (`"agy"`) + `InteractiveTui`
//! - Unregistered provider enter failure rollback (no orphan `wrk-*` session)

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use nession_agent::coding_agent::{CodingAgentEndpoint, CodingAgentExtension};
use nession_agent::connection::ServerClient;
use nession_agent::extension::ExtensionRegistry;
use nession_agent::tmux::cmd::TmuxCmd;
use nession_agent::tmux::manager::SessionManager;
use nession_coding_agent::{
    Activity, Binding, CancelOutcome, CancelTarget, Completeness, ConversationRef,
    ConversationSummary, DeliveryGuarantee, Discovery, EnterOutcome, EnterTarget, ExitOutcome,
    Freshness, GuardedRuntime, HistoryScope, HistoryScopeResolver, HistorySelector,
    HistorySnapshot, MessageSnapshot, ProcessPresence, Provider, ProviderDescriptor, ReceiptStore,
    RecoveryHint, Refusal, RuntimeActivity, RuntimeControlMode, RuntimeControlOperation,
    RuntimeControlTransport, RuntimeObservation, RuntimeRef, SessionRef, SubmitOutcome,
};
use nession_common::config::ServerConfig;
use nession_protocol::contracts::agent::v1::AgentMetadata;
use nession_protocol::contracts::worker::v1::{
    WorkerRunResponsePayload, WorkerWorkRef, WorkerWorkRefKind,
};
use nession_server::db::Database;
use nession_server::server::WebSocketServer;
use nession_server::worker::WorkerLauncher;
use serde_json::{json, Value};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::current_timestamp;

const SERVER_TOKEN: &str = "worker-launcher-5882-token";
const AGENT_ID: &str = "agent-worker-5882";

struct PrivateTmux {
    cmd: TmuxCmd,
}

impl PrivateTmux {
    fn new(socket_path: PathBuf) -> Self {
        Self {
            cmd: TmuxCmd::new("tmux", socket_path),
        }
    }

    fn cmd(&self) -> TmuxCmd {
        self.cmd.clone()
    }
}

impl Drop for PrivateTmux {
    fn drop(&mut self) {
        let _ = self.cmd.output_blocking(&["kill-server"]);
    }
}

struct StaticScopeResolver;

#[async_trait]
impl HistoryScopeResolver for StaticScopeResolver {
    async fn resolve(
        &self,
        agent_id: &str,
        provider_id: &str,
        _selector: HistorySelector<'_>,
    ) -> Result<HistoryScope, Refusal> {
        Ok(HistoryScope {
            agent_id: agent_id.to_string(),
            provider_id: provider_id.to_string(),
            storage_scope_id: "default".to_string(),
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum StubEnterBehavior {
    ImmediateReady,
    PendingThenReady { pending_polls: usize },
    PendingForever,
    PendingThenFailed { pending_polls: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum StubRuntimeState {
    Pending {
        remaining_polls: usize,
        fail_with: Option<&'static str>,
    },
    Ready,
    Failed {
        reason: &'static str,
    },
}

#[derive(Clone)]
struct ActiveStubRuntime {
    runtime_ref: RuntimeRef,
    conversation_ref: ConversationRef,
    control_transport: Option<RuntimeControlTransport>,
    state: StubRuntimeState,
}

type EnterCallLog = Arc<Mutex<Vec<(String, String, Option<RuntimeControlTransport>)>>>;
type SubmitCallLog = Arc<Mutex<Vec<(String, String, String, Option<ConversationRef>)>>>;
type StatusPollLog = Arc<Mutex<Vec<(String, String)>>>;

#[derive(Clone)]
struct RecordedCalls {
    enters: EnterCallLog,
    submits: SubmitCallLog,
    status_polls: StatusPollLog,
}

impl RecordedCalls {
    fn new() -> Self {
        Self {
            enters: Arc::new(Mutex::new(Vec::new())),
            submits: Arc::new(Mutex::new(Vec::new())),
            status_polls: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

struct StubProvider {
    provider_id: &'static str,
    display_name: &'static str,
    enter_behavior: StubEnterBehavior,
    active: Mutex<BTreeMap<String, ActiveStubRuntime>>,
    calls: RecordedCalls,
}

impl StubProvider {
    fn new(
        provider_id: &'static str,
        display_name: &'static str,
        enter_behavior: StubEnterBehavior,
        calls: RecordedCalls,
    ) -> Self {
        Self {
            provider_id,
            display_name,
            enter_behavior,
            active: Mutex::new(BTreeMap::new()),
            calls,
        }
    }
}

#[async_trait]
impl Provider for StubProvider {
    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            provider_id: self.provider_id.to_string(),
            display_name: self.display_name.to_string(),
        }
    }

    async fn status(&self, session: &SessionRef) -> Result<Discovery, Refusal> {
        self.calls
            .status_polls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((self.provider_id.to_string(), session.session.clone()));

        let rt = {
            let mut active = self
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(entry) = active.get_mut(&session.session) else {
                return Ok(Discovery::Absent);
            };
            if let StubRuntimeState::Pending {
                remaining_polls,
                fail_with,
            } = entry.state
            {
                if remaining_polls == 0 {
                    entry.state = match fail_with {
                        Some(reason) => StubRuntimeState::Failed { reason },
                        None => StubRuntimeState::Ready,
                    };
                } else if remaining_polls < usize::MAX {
                    entry.state = StubRuntimeState::Pending {
                        remaining_polls: remaining_polls - 1,
                        fail_with,
                    };
                }
            }
            entry.clone()
        };

        let delivery = match rt.control_transport {
            Some(RuntimeControlTransport::ManagedPty) => DeliveryGuarantee::PtyWriteOnly,
            _ => DeliveryGuarantee::NativeRpcAck,
        };
        let observation = match rt.state {
            StubRuntimeState::Pending { .. } => RuntimeObservation {
                runtime_ref: rt.runtime_ref,
                process: ProcessPresence::Running,
                activity: RuntimeActivity::Waiting,
                waiting_reason: Some("acp_session_starting".to_string()),
                native_turn_ref: None,
                binding: Binding::Unbound,
                observed_at: Utc::now(),
                source: nession_coding_agent::ObservationSource::Provider,
                freshness: Freshness::Current,
                control_mode: Some(RuntimeControlMode::NativeManaged),
                recovery_hint: Some(RecoveryHint::None),
                control_transport: rt.control_transport,
                delivery_guarantee: Some(delivery),
                binding_reason: Some("pending_handshake".to_string()),
                last_verified_conversation_ref: None,
            },
            StubRuntimeState::Ready => RuntimeObservation {
                runtime_ref: rt.runtime_ref,
                process: ProcessPresence::Running,
                activity: RuntimeActivity::Idle,
                waiting_reason: None,
                native_turn_ref: None,
                binding: Binding::Verified {
                    conversation_ref: rt.conversation_ref,
                },
                observed_at: Utc::now(),
                source: nession_coding_agent::ObservationSource::Provider,
                freshness: Freshness::Current,
                control_mode: Some(RuntimeControlMode::NativeManaged),
                recovery_hint: Some(RecoveryHint::None),
                control_transport: rt.control_transport,
                delivery_guarantee: Some(delivery),
                binding_reason: None,
                last_verified_conversation_ref: None,
            },
            StubRuntimeState::Failed { reason } => RuntimeObservation {
                runtime_ref: rt.runtime_ref,
                process: ProcessPresence::NotRunning,
                activity: RuntimeActivity::Unknown,
                waiting_reason: Some(reason.to_string()),
                native_turn_ref: None,
                binding: Binding::Unbound,
                observed_at: Utc::now(),
                source: nession_coding_agent::ObservationSource::Provider,
                freshness: Freshness::Current,
                control_mode: Some(RuntimeControlMode::ObservationOnly),
                recovery_hint: Some(RecoveryHint::None),
                control_transport: Some(RuntimeControlTransport::ObservationOnly),
                delivery_guarantee: Some(DeliveryGuarantee::None),
                binding_reason: Some(reason.to_string()),
                last_verified_conversation_ref: None,
            },
        };
        Ok(Discovery::Present {
            observation: Box::new(observation),
        })
    }

    async fn control_capability(
        &self,
        observation: &RuntimeObservation,
        _operation: RuntimeControlOperation,
    ) -> Result<(), Refusal> {
        let active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match active.get(&observation.runtime_ref.target.session) {
            Some(rt) if rt.state == StubRuntimeState::Ready => Ok(()),
            Some(rt) if matches!(rt.state, StubRuntimeState::Pending { .. }) => {
                Err(Refusal::Conflict)
            }
            _ => Err(Refusal::Unsupported),
        }
    }

    async fn enter(&self, target: &EnterTarget) -> Result<EnterOutcome, Refusal> {
        let conv_ref = ConversationRef {
            scope: HistoryScope {
                agent_id: target.session.agent_id.clone(),
                provider_id: self.provider_id.to_string(),
                storage_scope_id: "default".to_string(),
            },
            provider_conversation_id: format!(
                "conv-{}-{}",
                self.provider_id, target.session.session
            ),
        };
        let runtime_ref = RuntimeRef {
            target: target.session.clone(),
            session_instance_id: target.expected_session_instance_id.clone(),
            runtime_instance_id: format!(
                "rt-{}-{}",
                self.provider_id,
                uuid::Uuid::new_v4().simple()
            ),
            provider_id: self.provider_id.to_string(),
        };
        let (state, outcome) = match self.enter_behavior {
            StubEnterBehavior::ImmediateReady => (
                StubRuntimeState::Ready,
                EnterOutcome::Entered {
                    runtime_ref: Box::new(runtime_ref.clone()),
                    conversation_ref: Some(conv_ref.clone()),
                },
            ),
            StubEnterBehavior::PendingThenReady { pending_polls } => (
                StubRuntimeState::Pending {
                    remaining_polls: pending_polls,
                    fail_with: None,
                },
                EnterOutcome::Pending,
            ),
            StubEnterBehavior::PendingForever => (
                StubRuntimeState::Pending {
                    remaining_polls: usize::MAX,
                    fail_with: None,
                },
                EnterOutcome::Pending,
            ),
            StubEnterBehavior::PendingThenFailed { pending_polls } => (
                StubRuntimeState::Pending {
                    remaining_polls: pending_polls,
                    fail_with: Some("acp_initialize_timeout"),
                },
                EnterOutcome::Pending,
            ),
        };
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                target.session.session.clone(),
                ActiveStubRuntime {
                    runtime_ref,
                    conversation_ref: conv_ref,
                    control_transport: target.control_transport,
                    state,
                },
            );
        self.calls
            .enters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((
                self.provider_id.to_string(),
                target.session.session.clone(),
                target.control_transport,
            ));
        Ok(outcome)
    }

    async fn submit(&self, target: &GuardedRuntime, prompt: &str) -> SubmitOutcome {
        self.calls
            .submits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((
                self.provider_id.to_string(),
                target.runtime_ref.target.session.clone(),
                prompt.to_string(),
                target.expected_conversation_ref.clone(),
            ));
        let active = self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&target.runtime_ref.target.session)
            .cloned();
        let Some(rt) = active else {
            return SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::NotFound,
            };
        };
        if rt.state != StubRuntimeState::Ready {
            return SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Conflict,
            };
        }
        // Match real provider guards (`nession-agy`, `nession-claude-code`, `nession-codex`).
        if target.expected_conversation_ref.as_ref() != Some(&rt.conversation_ref) {
            return SubmitOutcome::RefusedBeforeSend {
                reason: Refusal::Conflict,
            };
        }
        if rt.control_transport == Some(RuntimeControlTransport::ManagedPty) {
            SubmitOutcome::InputDispatched
        } else {
            SubmitOutcome::Accepted {
                conversation_ref: rt.conversation_ref,
                native_turn_ref: Some(format!("turn-{}", self.provider_id)),
            }
        }
    }

    async fn cancel(&self, _target: &CancelTarget) -> Result<CancelOutcome, Refusal> {
        Ok(CancelOutcome::Confirmed)
    }

    async fn exit(&self, target: &GuardedRuntime) -> Result<ExitOutcome, Refusal> {
        self.active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&target.runtime_ref.target.session);
        Ok(ExitOutcome::Exited)
    }

    async fn conversations(&self, _scope: &HistoryScope) -> Result<HistorySnapshot, Refusal> {
        Ok(HistorySnapshot {
            generation: "g-1".to_string(),
            completeness: Completeness::Complete,
            items: Vec::new(),
        })
    }

    async fn messages(&self, conversation: &ConversationRef) -> Result<MessageSnapshot, Refusal> {
        Ok(MessageSnapshot {
            generation: "g-1".to_string(),
            conversation: ConversationSummary {
                conversation_ref: conversation.clone(),
                title: None,
                cwd: None,
                created_at: None,
                last_activity_at: None,
                last_message_preview: None,
                activity: Activity::Inactive,
            },
            items: Vec::new(),
            completeness: Completeness::Complete,
        })
    }
}

async fn start_server() -> anyhow::Result<(
    std::net::SocketAddr,
    tokio::task::JoinHandle<()>,
    tempfile::TempDir,
    Arc<Database>,
)> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("server.db").to_string_lossy().into_owned();
    let config = ServerConfig {
        listen_address: "127.0.0.1:0".to_string(),
        auth_token: SERVER_TOKEN.to_string(),
        db_path: db_path.clone(),
        image_blob_dir: dir
            .path()
            .join("images/blobs")
            .to_string_lossy()
            .into_owned(),
        image_build_dir: dir
            .path()
            .join("images/build")
            .to_string_lossy()
            .into_owned(),
        ..Default::default()
    };
    let db = Arc::new(Database::new(&db_path).await?);
    let mut server = WebSocketServer::new(config, Arc::clone(&db)).await?;
    let addr = server.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = server
            .run(nession_common::readiness::Readiness::Unwatched)
            .await;
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    Ok((addr, handle, dir, db))
}

async fn start_agent_with_coding_agent_registry(
    server_addr: std::net::SocketAddr,
    state_dir: PathBuf,
    calls: RecordedCalls,
    agy_enter_behavior: StubEnterBehavior,
) -> anyhow::Result<(
    nession_agent::connection::ServerClientHandle,
    PrivateTmux,
    Arc<SessionManager>,
)> {
    let tmux = PrivateTmux::new(state_dir.join("tmux.sock"));
    let session_mgr = Arc::new(
        SessionManager::for_tmux_cmd(tmux.cmd()).with_env_state_dir(state_dir.join("env")),
    );
    let receipt_store = Arc::new(ReceiptStore::in_memory());
    let providers: Vec<Arc<dyn Provider>> = vec![
        Arc::new(StubProvider::new(
            "claude",
            "Claude Code",
            StubEnterBehavior::ImmediateReady,
            calls.clone(),
        )),
        Arc::new(StubProvider::new("agy", "Agy", agy_enter_behavior, calls)),
    ];
    let endpoint = Arc::new(
        CodingAgentEndpoint::new_with_receipt_store(
            AGENT_ID,
            Arc::clone(&session_mgr),
            nession_agent::execution::mutation_scheduler(),
            providers,
            Arc::new(StaticScopeResolver),
            receipt_store,
        )
        .map_err(|e| anyhow::anyhow!("failed to construct CodingAgentEndpoint: {e}"))?,
    );
    let registry = Arc::new(ExtensionRegistry::new(
        AGENT_ID,
        vec![Box::new(CodingAgentExtension(endpoint))],
        nession_agent::protocol::served_descriptors()?,
    )?);
    let metadata = AgentMetadata {
        tmux_version: "3.3".to_string(),
        os_version: std::env::consts::OS.to_string(),
        nession_version: "0.1.0".to_string(),
        image_tag: "test".to_string(),
        architecture: std::env::consts::ARCH.to_string(),
        os: std::env::consts::OS.to_string(),
        variant: None,
    };
    let client = ServerClient::new(
        format!("ws://{server_addr}"),
        SERVER_TOKEN,
        AGENT_ID,
        "test-host",
        "127.0.0.1",
        0,
        None,
        vec![],
        None,
        metadata,
        Arc::clone(&session_mgr),
        state_dir.to_string_lossy().into_owned(),
        Some(registry),
        nession_common::SecretString::new("agent-token-5882"),
        nession_agent::execution::mutation_scheduler(),
    );
    let (handle, _events) = client.connect_and_run().await?;
    Ok((handle, tmux, session_mgr))
}

type WsSink = futures_util::stream::SplitSink<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    WsMessage,
>;
type WsStream = futures_util::stream::SplitStream<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
>;

async fn connect_authed_client(
    server_addr: std::net::SocketAddr,
) -> anyhow::Result<(WsSink, WsStream)> {
    let (stream, _) = connect_async(format!("ws://{server_addr}")).await?;
    let (mut sink, mut rx) = stream.split();
    let reply = send_rpc(
        &mut sink,
        &mut rx,
        "server.auth",
        json!({ "auth_token": SERVER_TOKEN }),
    )
    .await?;
    anyhow::ensure!(
        reply.pointer("/payload/status").and_then(Value::as_str) == Some("success"),
        "auth refused: {reply}"
    );
    Ok((sink, rx))
}

async fn send_rpc(
    sink: &mut WsSink,
    rx: &mut WsStream,
    msg_type: &str,
    payload: Value,
) -> anyhow::Result<Value> {
    let id = uuid::Uuid::new_v4().to_string();
    let frame = json!({
        "msg_type": msg_type,
        "id": id,
        "timestamp": current_timestamp(),
        "payload": payload,
    });
    sink.send(WsMessage::Text(frame.to_string())).await?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            anyhow::bail!("timed out waiting for reply to {msg_type} ({id})");
        }
        match tokio::time::timeout(remaining, rx.next()).await? {
            Some(Ok(WsMessage::Text(text))) => {
                let parsed: Value = serde_json::from_str(&text)?;
                if parsed.get("id").and_then(Value::as_str) == Some(&id) {
                    return Ok(parsed);
                }
            }
            Some(Ok(WsMessage::Ping(_) | WsMessage::Pong(_))) => {}
            Some(Ok(other)) => anyhow::bail!("unexpected WS frame: {other:?}"),
            Some(Err(err)) => return Err(err.into()),
            None => anyhow::bail!("WebSocket closed while waiting for {msg_type}"),
        }
    }
}

async fn wait_for_agent_online(sink: &mut WsSink, rx: &mut WsStream) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let reply = send_rpc(sink, rx, "server.agent.list", json!({})).await?;
        let ready = reply
            .pointer("/payload/agents")
            .and_then(Value::as_array)
            .is_some_and(|agents| {
                agents.iter().any(|agent| {
                    agent.get("agent_id").and_then(Value::as_str) == Some(AGENT_ID)
                        && agent.get("status").and_then(Value::as_str) == Some("online")
                })
            });
        if ready {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!("agent {AGENT_ID} did not come online in time: {reply}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn worker_launcher_real_extension_registry_matrix_claude_and_agy_acp_and_tui() {
    let (server_addr, server_handle, _server_dir, _db) =
        start_server().await.expect("start server");
    let agent_dir = tempfile::tempdir().expect("agent dir");
    let calls = RecordedCalls::new();
    let (_agent_handle, _tmux, _session_mgr) = start_agent_with_coding_agent_registry(
        server_addr,
        agent_dir.path().to_path_buf(),
        calls.clone(),
        StubEnterBehavior::ImmediateReady,
    )
    .await
    .expect("start agent");

    let (mut sink, mut rx) = connect_authed_client(server_addr)
        .await
        .expect("connect client");
    wait_for_agent_online(&mut sink, &mut rx)
        .await
        .expect("wait agent online");

    let working_dir = agent_dir.path().to_string_lossy().into_owned();
    let matrix = [
        (
            "worker-claude-acp",
            "claude-code",
            "claude",
            "managed_acp",
            Some(RuntimeControlTransport::NativeStreamJson),
        ),
        (
            "worker-claude-tui",
            "claude-code",
            "claude",
            "interactive_tui",
            Some(RuntimeControlTransport::ManagedPty),
        ),
        (
            "worker-agy-acp",
            "agy",
            "agy",
            "managed_acp",
            Some(RuntimeControlTransport::NativeAcp),
        ),
        (
            "worker-agy-tui",
            "agy",
            "agy",
            "interactive_tui",
            Some(RuntimeControlTransport::ManagedPty),
        ),
    ];

    for (worker_id, wire_provider, expected_runtime_provider, launch_mode, expected_transport) in
        matrix
    {
        let prompt = format!("Run task for {worker_id}");
        let created = send_rpc(
            &mut sink,
            &mut rx,
            "server.worker.create",
            json!({
                "worker_id": worker_id,
                "name": worker_id,
                "target": {
                    "kind": "direct",
                    "agent_id": AGENT_ID,
                    "working_dir": working_dir,
                },
                "env_selection": { "kind": "replace", "env_files": [] },
                "provider_id": wire_provider,
                "launch_mode": launch_mode,
                "base_prompt": prompt,
            }),
        )
        .await
        .expect("create worker");
        assert_eq!(
            created["payload"]["success"], true,
            "{worker_id}: {created}"
        );

        let run_msg = send_rpc(
            &mut sink,
            &mut rx,
            "server.worker.run",
            json!({ "worker_id": worker_id }),
        )
        .await
        .expect("run worker");
        let resp: WorkerRunResponsePayload =
            serde_json::from_value(run_msg["payload"].clone()).expect("decode worker run reply");
        assert!(resp.success, "{worker_id}: {resp:?}");
        assert!(resp.provider_entered, "{worker_id}: {resp:?}");
        assert!(resp.prompt_submitted, "{worker_id}: {resp:?}");
        assert!(resp.submission_receipt.is_some(), "{worker_id}: {resp:?}");
        let session_name = resp.session_name.clone().expect("session_name");

        let enter_hit = calls
            .enters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|(_, s, _)| s == &session_name)
            .cloned()
            .expect("recorded enter");
        assert_eq!(enter_hit.0, expected_runtime_provider, "{worker_id}");
        assert_eq!(enter_hit.2, expected_transport, "{worker_id}");

        let submit_hit = calls
            .submits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|(_, s, _, _)| s == &session_name)
            .cloned()
            .expect("recorded submit");
        assert_eq!(submit_hit.0, expected_runtime_provider, "{worker_id}");
        assert!(
            submit_hit.2.contains(&prompt),
            "{worker_id}: {}",
            submit_hit.2
        );
        assert_eq!(
            submit_hit
                .3
                .as_ref()
                .map(|c| c.provider_conversation_id.as_str()),
            Some(format!("conv-{expected_runtime_provider}-{session_name}").as_str()),
            "{worker_id}: expected_conversation_ref must be forwarded"
        );
    }

    server_handle.abort();
}

#[tokio::test]
async fn worker_launcher_real_extension_registry_rolls_back_orphan_session_on_enter_failure() {
    let (server_addr, server_handle, _server_dir, _db) =
        start_server().await.expect("start server");
    let agent_dir = tempfile::tempdir().expect("agent dir");
    let calls = RecordedCalls::new();
    let (_agent_handle, _tmux, session_mgr) = start_agent_with_coding_agent_registry(
        server_addr,
        agent_dir.path().to_path_buf(),
        calls,
        StubEnterBehavior::ImmediateReady,
    )
    .await
    .expect("start agent");

    let (mut sink, mut rx) = connect_authed_client(server_addr)
        .await
        .expect("connect client");
    wait_for_agent_online(&mut sink, &mut rx)
        .await
        .expect("wait agent online");

    let working_dir = agent_dir.path().to_string_lossy().into_owned();
    let created = send_rpc(
        &mut sink,
        &mut rx,
        "server.worker.create",
        json!({
            "worker_id": "worker-unregistered-codex",
            "name": "Missing Codex",
            "target": {
                "kind": "direct",
                "agent_id": AGENT_ID,
                "working_dir": working_dir,
            },
            "env_selection": { "kind": "replace", "env_files": [] },
            "provider_id": "codex",
            "launch_mode": "managed_acp",
            "base_prompt": "Should fail enter and rollback.",
        }),
    )
    .await
    .expect("create worker");
    assert_eq!(created["payload"]["success"], true, "{created}");

    let run_msg = send_rpc(
        &mut sink,
        &mut rx,
        "server.worker.run",
        json!({ "worker_id": "worker-unregistered-codex" }),
    )
    .await
    .expect("run worker");
    let resp: WorkerRunResponsePayload =
        serde_json::from_value(run_msg["payload"].clone()).expect("decode worker run reply");
    assert!(!resp.success, "{resp:?}");
    assert!(!resp.provider_entered, "{resp:?}");
    assert!(!resp.prompt_submitted, "{resp:?}");
    assert!(resp.session_id.is_none(), "expected rollback: {resp:?}");
    assert!(resp.instance_id.is_none(), "expected rollback: {resp:?}");
    assert!(resp.error.is_some(), "{resp:?}");

    let tmux_sessions = session_mgr
        .list_sessions()
        .await
        .expect("list private tmux sessions");
    assert!(
        !tmux_sessions.iter().any(|s| s.name.starts_with("wrk-")),
        "orphan wrk-* tmux session leaked: {tmux_sessions:?}"
    );

    let list_reply = send_rpc(&mut sink, &mut rx, "server.session.list", json!({}))
        .await
        .expect("list server sessions");
    let leaked = list_reply
        .pointer("/payload/sessions")
        .and_then(Value::as_array)
        .is_some_and(|rows| {
            rows.iter().any(|r| {
                r.get("session_name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.starts_with("wrk-"))
            })
        });
    assert!(
        !leaked,
        "orphan wrk-* session remained in server list: {list_reply}"
    );

    server_handle.abort();
}

async fn create_native_work(
    sink: &mut WsSink,
    rx: &mut WsStream,
    title: &str,
) -> anyhow::Result<String> {
    let reply = send_rpc(
        sink,
        rx,
        "server.work.create",
        json!({ "title": title, "description": "integration test work" }),
    )
    .await?;
    anyhow::ensure!(
        reply.pointer("/payload/success").and_then(Value::as_bool) == Some(true),
        "create native work refused: {reply}"
    );
    reply
        .pointer("/payload/work/work_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("create native work omitted work_id: {reply}"))
}

async fn assert_no_orphan_wrk_session(
    sink: &mut WsSink,
    rx: &mut WsStream,
    session_mgr: &SessionManager,
) -> anyhow::Result<()> {
    let tmux_sessions = session_mgr.list_sessions().await?;
    anyhow::ensure!(
        !tmux_sessions.iter().any(|s| s.name.starts_with("wrk-")),
        "orphan wrk-* tmux session leaked: {tmux_sessions:?}"
    );

    let list_reply = send_rpc(sink, rx, "server.session.list", json!({})).await?;
    let leaked = list_reply
        .pointer("/payload/sessions")
        .and_then(Value::as_array)
        .is_some_and(|rows| {
            rows.iter().any(|r| {
                r.get("session_name")
                    .and_then(Value::as_str)
                    .is_some_and(|n| n.starts_with("wrk-"))
            })
        });
    anyhow::ensure!(
        !leaked,
        "orphan wrk-* session remained in server list: {list_reply}"
    );
    Ok(())
}

#[tokio::test]
async fn worker_launcher_polls_status_v2_on_pending_enter_until_ready_and_forwards_conversation_ref(
) {
    let (server_addr, server_handle, _server_dir, _db) =
        start_server().await.expect("start server");
    let agent_dir = tempfile::tempdir().expect("agent dir");
    let calls = RecordedCalls::new();
    let (_agent_handle, _tmux, _session_mgr) = start_agent_with_coding_agent_registry(
        server_addr,
        agent_dir.path().to_path_buf(),
        calls.clone(),
        StubEnterBehavior::PendingThenReady { pending_polls: 2 },
    )
    .await
    .expect("start agent");

    let (mut sink, mut rx) = connect_authed_client(server_addr)
        .await
        .expect("connect client");
    wait_for_agent_online(&mut sink, &mut rx)
        .await
        .expect("wait agent online");

    let work_id = create_native_work(&mut sink, &mut rx, "Pending enter ready")
        .await
        .expect("create native work");
    let worker_id = "worker-agy-pending-ready";
    let _poll_guard = WorkerLauncher::scope_pending_enter_poll_policy(
        worker_id,
        Duration::from_secs(5),
        Duration::from_millis(40),
    );
    let working_dir = agent_dir.path().to_string_lossy().into_owned();
    let created = send_rpc(
        &mut sink,
        &mut rx,
        "server.worker.create",
        json!({
            "worker_id": worker_id,
            "name": "Pending Ready AGY",
            "target": {
                "kind": "direct",
                "agent_id": AGENT_ID,
                "working_dir": working_dir,
            },
            "env_selection": { "kind": "replace", "env_files": [] },
            "provider_id": "agy",
            "launch_mode": "managed_acp",
            "base_prompt": "Proceed after pending handshake.",
        }),
    )
    .await
    .expect("create worker");
    assert_eq!(created["payload"]["success"], true, "{created}");

    let run_msg = send_rpc(
        &mut sink,
        &mut rx,
        "server.worker.run",
        json!({
            "worker_id": worker_id,
            "work_ref": { "kind": "native", "ref_key": work_id },
        }),
    )
    .await
    .expect("run worker");
    let resp: WorkerRunResponsePayload =
        serde_json::from_value(run_msg["payload"].clone()).expect("decode worker run reply");
    assert!(resp.success, "{resp:?}");
    assert!(resp.provider_entered, "{resp:?}");
    assert!(resp.prompt_submitted, "{resp:?}");
    assert!(resp.work_binding.is_some(), "{resp:?}");
    let session_name = resp.session_name.expect("session_name");

    let poll_count = calls
        .status_polls
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter(|(p, s)| p == "agy" && s == &session_name)
        .count();
    assert!(
        poll_count >= 3,
        "expected status_v2 polling across Pending -> Ready, got {poll_count} polls"
    );

    let submit_hit = calls
        .submits
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(_, s, _, _)| s == &session_name)
        .cloned()
        .expect("recorded submit");
    assert_eq!(
        submit_hit
            .3
            .as_ref()
            .map(|c| c.provider_conversation_id.as_str()),
        Some(format!("conv-agy-{session_name}").as_str())
    );

    server_handle.abort();
}

#[tokio::test]
async fn worker_launcher_rolls_back_orphan_session_and_work_binding_on_pending_enter_timeout() {
    let (server_addr, server_handle, _server_dir, db) = start_server().await.expect("start server");
    let agent_dir = tempfile::tempdir().expect("agent dir");
    let calls = RecordedCalls::new();
    let (_agent_handle, _tmux, session_mgr) = start_agent_with_coding_agent_registry(
        server_addr,
        agent_dir.path().to_path_buf(),
        calls.clone(),
        StubEnterBehavior::PendingForever,
    )
    .await
    .expect("start agent");

    let (mut sink, mut rx) = connect_authed_client(server_addr)
        .await
        .expect("connect client");
    wait_for_agent_online(&mut sink, &mut rx)
        .await
        .expect("wait agent online");

    let work_id = create_native_work(&mut sink, &mut rx, "Pending enter timeout")
        .await
        .expect("create native work");
    let worker_id = "worker-agy-pending-timeout";
    let _poll_guard = WorkerLauncher::scope_pending_enter_poll_policy(
        worker_id,
        Duration::from_millis(300),
        Duration::from_millis(40),
    );
    let working_dir = agent_dir.path().to_string_lossy().into_owned();
    let created = send_rpc(
        &mut sink,
        &mut rx,
        "server.worker.create",
        json!({
            "worker_id": worker_id,
            "name": "Pending Timeout AGY",
            "target": {
                "kind": "direct",
                "agent_id": AGENT_ID,
                "working_dir": working_dir,
            },
            "env_selection": { "kind": "replace", "env_files": [] },
            "provider_id": "agy",
            "launch_mode": "managed_acp",
            "base_prompt": "Should time out and rollback.",
        }),
    )
    .await
    .expect("create worker");
    assert_eq!(created["payload"]["success"], true, "{created}");

    let run_msg = send_rpc(
        &mut sink,
        &mut rx,
        "server.worker.run",
        json!({
            "worker_id": worker_id,
            "work_ref": { "kind": "native", "ref_key": work_id },
        }),
    )
    .await
    .expect("run worker");
    let resp: WorkerRunResponsePayload =
        serde_json::from_value(run_msg["payload"].clone()).expect("decode worker run reply");
    assert!(!resp.success, "{resp:?}");
    assert!(!resp.provider_entered, "{resp:?}");
    assert!(!resp.prompt_submitted, "{resp:?}");
    assert!(resp.session_id.is_none(), "expected rollback: {resp:?}");
    assert!(resp.instance_id.is_none(), "expected rollback: {resp:?}");
    assert!(
        resp.work_binding.is_none(),
        "expected binding rollback: {resp:?}"
    );
    let err = resp.error.as_deref().unwrap_or("");
    assert!(err.contains("Timed out"), "unexpected error: {err}");

    let poll_count = calls
        .status_polls
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter(|(p, _)| p == "agy")
        .count();
    assert!(
        poll_count >= 2,
        "expected multiple status_v2 polls, got {poll_count}"
    );
    assert!(
        calls
            .submits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty(),
        "submit must never fire while enter is still Pending"
    );

    assert_no_orphan_wrk_session(&mut sink, &mut rx, &session_mgr)
        .await
        .expect("assert no orphan session");
    let bindings = db
        .list_work_session_bindings_for_work(&WorkerWorkRef {
            kind: WorkerWorkRefKind::Native,
            ref_key: work_id,
        })
        .await
        .expect("list work bindings");
    assert!(
        bindings.is_empty(),
        "orphan work binding leaked: {bindings:?}"
    );

    server_handle.abort();
}

#[tokio::test]
async fn worker_launcher_rolls_back_orphan_session_and_work_binding_on_pending_enter_terminal_failure(
) {
    let (server_addr, server_handle, _server_dir, db) = start_server().await.expect("start server");
    let agent_dir = tempfile::tempdir().expect("agent dir");
    let calls = RecordedCalls::new();
    let (_agent_handle, _tmux, session_mgr) = start_agent_with_coding_agent_registry(
        server_addr,
        agent_dir.path().to_path_buf(),
        calls.clone(),
        StubEnterBehavior::PendingThenFailed { pending_polls: 1 },
    )
    .await
    .expect("start agent");

    let (mut sink, mut rx) = connect_authed_client(server_addr)
        .await
        .expect("connect client");
    wait_for_agent_online(&mut sink, &mut rx)
        .await
        .expect("wait agent online");

    let work_id = create_native_work(&mut sink, &mut rx, "Pending enter terminal failure")
        .await
        .expect("create native work");
    let worker_id = "worker-agy-pending-fail";
    let _poll_guard = WorkerLauncher::scope_pending_enter_poll_policy(
        worker_id,
        Duration::from_secs(5),
        Duration::from_millis(40),
    );
    let working_dir = agent_dir.path().to_string_lossy().into_owned();
    let created = send_rpc(
        &mut sink,
        &mut rx,
        "server.worker.create",
        json!({
            "worker_id": worker_id,
            "name": "Pending Fail AGY",
            "target": {
                "kind": "direct",
                "agent_id": AGENT_ID,
                "working_dir": working_dir,
            },
            "env_selection": { "kind": "replace", "env_files": [] },
            "provider_id": "agy",
            "launch_mode": "managed_acp",
            "base_prompt": "Should fail fast and rollback.",
        }),
    )
    .await
    .expect("create worker");
    assert_eq!(created["payload"]["success"], true, "{created}");

    let run_msg = send_rpc(
        &mut sink,
        &mut rx,
        "server.worker.run",
        json!({
            "worker_id": worker_id,
            "work_ref": { "kind": "native", "ref_key": work_id },
        }),
    )
    .await
    .expect("run worker");
    let resp: WorkerRunResponsePayload =
        serde_json::from_value(run_msg["payload"].clone()).expect("decode worker run reply");
    assert!(!resp.success, "{resp:?}");
    assert!(!resp.provider_entered, "{resp:?}");
    assert!(!resp.prompt_submitted, "{resp:?}");
    assert!(resp.session_id.is_none(), "expected rollback: {resp:?}");
    assert!(resp.instance_id.is_none(), "expected rollback: {resp:?}");
    assert!(
        resp.work_binding.is_none(),
        "expected binding rollback: {resp:?}"
    );
    let err = resp.error.as_deref().unwrap_or("");
    assert!(
        err.contains("acp_initialize_timeout"),
        "expected terminal failure reason in error: {err}"
    );
    assert!(
        calls
            .submits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty(),
        "submit must never fire after terminal enter failure"
    );

    assert_no_orphan_wrk_session(&mut sink, &mut rx, &session_mgr)
        .await
        .expect("assert no orphan session");
    let bindings = db
        .list_work_session_bindings_for_work(&WorkerWorkRef {
            kind: WorkerWorkRefKind::Native,
            ref_key: work_id,
        })
        .await
        .expect("list work bindings");
    assert!(
        bindings.is_empty(),
        "orphan work binding leaked: {bindings:?}"
    );

    server_handle.abort();
}
