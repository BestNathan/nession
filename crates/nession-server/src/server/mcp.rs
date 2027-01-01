//! The Server's MCP backends (`#3264`).
//!
//! The Server hosts MCP by injecting **its own business services**, not a
//! second implementation:
//!
//! * Server-owned discovery dispatches through the same `server_routes!`
//!   table a Web or CLI connection reaches, using a detached authenticated
//!   handler.
//! * Agent-owned Session tools route to the explicitly named Agent through the
//!   existing command broker. The Server host never creates a tmux Session
//!   itself.
//!
//! The Server-owned ENV operations use the existing Server route table, including
//! its in-use and overwrite protections; Agent-owned Session tools still route
//! to the Agent that owns the Session.

use std::sync::Arc;

use nession_common::config::ServerConfig;
use nession_mcp::backend::{ClusterBackend, McpCapabilitySnapshot, NodeBackend};
use nession_mcp::error::{ToolError, ToolErrorKind};
use nession_mcp::pending_mutation::PendingMutation;
use nession_mcp::tools::nession_agent_create_session::SessionCreatedOutput;
use nession_mcp::tools::nession_agent_list_sessions::SessionListOutput;
use nession_mcp::{McpService, ServiceConfig};
use nession_protocol::contracts::agent::v1::{AgentListReply, AgentRefusal, WebAgentsListResponse};
use nession_protocol::contracts::env::v1::{
    ClientEnvDeletePayload, ClientEnvDeleteResponsePayload, ClientEnvGetPayload,
    ClientEnvGetResponsePayload, ClientEnvListResponsePayload, ClientEnvWritePayload,
    ClientEnvWriteResponsePayload,
};
use nession_protocol::contracts::project::v1::{
    ProjectGetPayload, ProjectGetResponsePayload, ProjectListResponsePayload,
};
use nession_protocol::contracts::session::v1::{
    ClientSessionCapturePayload, ClientSessionCreatePayload, ClientSessionCreateResponsePayload,
    ClientSessionEnvBindingGetPayload, ClientSessionEnvBindingReapplyPayload,
    ClientSessionEnvBindingResponsePayload, ClientSessionEnvBindingSetPayload,
    ClientSessionInputPayload, ServerSessionListReply, SessionCapturePayload,
    SessionCaptureResponse, SessionInitialMetadata, SessionInputPayload, SessionInputResponse,
    SessionKillResponse, SessionMetadata, SessionMetadataPatchPayload, SessionMetadataResponse,
    SessionRef, SessionRefusal, WebSessionCaptureResponse, WebSessionInputResponse,
    WebSessionMetadataGetPayload, WebSessionMetadataPatchPayload, WebSessionsListResponse,
};
use nession_protocol::Message;
use nession_runtime::frame::WsFrame;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use crate::registry::{AgentRegistry, AgentStatus};
use crate::server::execution::{
    Lanes, ResourceKey, DEFAULT_MUTATIONS_IN_FLIGHT, DEFAULT_QUERY_CONCURRENCY, LANE_LABEL,
};
use crate::server::handler::{
    dispatch_server, ConnectionHandler, ConnectionHandlerConfig, ConnectionHandlerDeps,
    HandlerAction,
};
use nession_runtime::lane::{AdmitError, KeyedLane};

/// Build the Server-hosted MCP service when `[mcp] enabled = true`.
pub(crate) fn build(
    config: &ServerConfig,
    deps: ConnectionHandlerDeps,
    mutations: Arc<KeyedLane<ResourceKey>>,
) -> anyhow::Result<Option<Arc<McpService>>> {
    if !config.mcp.enabled {
        return Ok(None);
    }
    // Fail closed even when a caller constructed `ServerConfig` directly
    // rather than through `validate()`.
    config
        .mcp
        .validate_for_host(&config.auth_token, "auth_token")?;

    let agent_registry = Arc::clone(&deps.agent_registry);
    // The contribution catalog is the Server's one owner of Agent manifests
    // (#3778). Production constructs it before this build so registration can
    // install manifests; a directly built service (tests) still gets a valid
    // baseline catalog rather than an empty route.
    let extension_tools = match deps.extension_tools.clone() {
        Some(tools) => tools,
        None => Arc::new(crate::server::extension_tools::ExtensionToolCatalog::new(
            Arc::clone(&deps.agent_registry),
            Arc::clone(&deps.command_broker),
        )?),
    };
    let handler = ConnectionHandler::new_authenticated(
        deps,
        ConnectionHandlerConfig {
            server_auth: nession_protocol::TokenVerifier::new(config.auth_token.clone()),
            heartbeat_interval_secs: config.heartbeat_interval_secs,
            terminal_cols: config.terminal_cols,
            terminal_web_font_size: config.terminal_web_font_size,
            mcp_enabled: config.mcp.enabled,
            mcp_path: config.mcp.path.clone(),
        },
    );

    let cluster = Arc::new(ServerClusterBackend {
        handler: handler.clone(),
        mutations: Arc::clone(&mutations),
        extension_tools: Arc::clone(&extension_tools),
    });
    let node = Arc::new(ServerNodeBackend {
        handler,
        agent_registry,
        mutations,
        extension_tools: Arc::clone(&extension_tools),
    });

    let allowed_hosts =
        config.mcp.allowed_hosts.clone().unwrap_or_else(|| {
            nession_mcp::service::allowed_hosts_for_bind(&config.listen_address)
        });
    let service_config = ServiceConfig {
        path: config.mcp.path.clone(),
        auth_token: nession_protocol::TokenVerifier::new(config.auth_token.clone()),
        allow_query_token: false, // Embedded hosts remain Bearer-only.
        tool_timeout: std::time::Duration::from_secs(config.mcp.tool_timeout_secs),
        max_concurrent_calls: config.mcp.max_concurrent_calls,
        allowed_origins: config.mcp.allowed_origins.clone(),
        allowed_hosts,
        page_size: nession_mcp::protocol::DEFAULT_PAGE_SIZE,
    };
    let service = Arc::new(McpService::with_catalog(
        service_config,
        cluster,
        node,
        extension_tools.catalog(),
    )?);
    // The contribution catalog and the mounted endpoint are both live now;
    // connect the explicit-manifest-update announcer to the endpoint's
    // legacy-session list-change notification (`#3778` P2).
    {
        let weak = Arc::downgrade(&service);
        extension_tools.set_change_notifier(Arc::new(move || {
            if let Some(service) = weak.upgrade() {
                service.notify_catalog_changed();
            }
        }));
    }
    Ok(Some(service))
}

struct ServerClusterBackend {
    handler: ConnectionHandler,
    mutations: Arc<KeyedLane<ResourceKey>>,
    /// The Server's capability evidence used to classify distributed
    /// candidates (#4825).
    extension_tools: Arc<crate::server::extension_tools::ExtensionToolCatalog>,
}

/// Route one unit through the Server's real handler table.
async fn dispatch_with(
    mut handler: ConnectionHandler,
    wire: &'static str,
    payload: Value,
) -> Result<Value, ToolError> {
    let message = Message::new(
        wire,
        uuid::Uuid::new_v4().to_string(),
        now_millis(),
        payload,
    );
    let action = dispatch_server(&mut handler, message)
        .await
        .map_err(|error| ToolError::backend(error.to_string()))?;
    match action {
        HandlerAction::Reply(Some(WsFrame::Text(text))) => {
            let envelope: Message<Value> = serde_json::from_str(&text)
                .map_err(|error| ToolError::backend(error.to_string()))?;
            Ok(envelope.payload)
        }
        HandlerAction::Reply(Some(_)) | HandlerAction::Reply(None) => Err(ToolError::backend(
            "the Server produced no JSON reply for this unit",
        )),
        HandlerAction::Relay { .. } | HandlerAction::Close | HandlerAction::CloseSuperseded => Err(
            ToolError::backend("the Server routed this unit away from a reply"),
        ),
    }
}

/// Route one unit and require its reply to be the typed Protocol contract.
///
/// The MCP Tool advertises the same type (`#3735`). A Server reply that does
/// not match it is a backend failure, never a successful untyped result.
async fn dispatch_typed<T>(
    handler: ConnectionHandler,
    wire: &'static str,
    payload: Value,
) -> Result<T, ToolError>
where
    T: DeserializeOwned,
{
    let value = dispatch_with(handler, wire, payload).await?;
    serde_json::from_value(value).map_err(|error| {
        ToolError::backend(format!(
            "the Server's `{wire}` reply does not match its typed contract: {error}"
        ))
    })
}

/// Interpret the `server.session.list` union for either Server-owned consumer.
///
/// The Project query and the Agent Session view must agree on what a refusal
/// means; neither may turn it into an empty list.
async fn list_sessions_via(
    handler: ConnectionHandler,
    agent_id: Option<&str>,
    force: bool,
) -> Result<WebSessionsListResponse, ToolError> {
    match dispatch_typed::<ServerSessionListReply>(
        handler,
        "server.session.list",
        json!({ "agent_id": agent_id, "force": force }),
    )
    .await?
    {
        ServerSessionListReply::Listed(listed) => Ok(listed),
        ServerSessionListReply::Refused(SessionRefusal {
            status,
            message,
            error_kind,
        }) => Err(session_refusal_to_tool_error(status, message, error_kind)),
    }
}

fn session_refusal_to_tool_error(
    status: String,
    message: String,
    error_kind: Option<String>,
) -> ToolError {
    if error_kind.as_deref()
        == Some(nession_protocol::contracts::session::v1::SCOPED_SESSION_CAPABILITY_REQUIRED_CODE)
    {
        ToolError::with_reason(
            ToolErrorKind::Unsupported,
            nession_protocol::contracts::session::v1::SCOPED_SESSION_CAPABILITY_REQUIRED_CODE,
            message,
        )
    } else {
        ToolError::backend(format!("{status}: {message}"))
    }
}

#[async_trait::async_trait]
impl ClusterBackend for ServerClusterBackend {
    async fn mcp_capabilities(&self) -> Result<Option<McpCapabilitySnapshot>, ToolError> {
        let (agents, revision) = self.extension_tools.capability_snapshot().await?;
        Ok(Some(McpCapabilitySnapshot {
            agents,
            revision: Some(revision),
        }))
    }

    async fn list_agents(&self) -> Result<WebAgentsListResponse, ToolError> {
        match dispatch_typed::<AgentListReply>(self.handler.clone(), "server.agent.list", json!({}))
            .await?
        {
            AgentListReply::Listed(listed) => Ok(listed),
            AgentListReply::Refused(AgentRefusal { status, message }) => {
                Err(ToolError::backend(format!("{status}: {message}")))
            }
        }
    }

    async fn list_sessions(
        &self,
        agent_id: Option<&str>,
        force: bool,
    ) -> Result<WebSessionsListResponse, ToolError> {
        list_sessions_via(self.handler.clone(), agent_id, force).await
    }

    async fn project_list(&self) -> Result<ProjectListResponsePayload, ToolError> {
        dispatch_typed(self.handler.clone(), "server.project.list", json!({})).await
    }

    async fn project_get(
        &self,
        payload: ProjectGetPayload,
    ) -> Result<ProjectGetResponsePayload, ToolError> {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.project.get", payload).await
    }

    async fn project_create(
        &self,
        payload: nession_protocol::contracts::project::v1::ProjectCreatePayload,
    ) -> Result<nession_protocol::contracts::project::v1::ProjectCreateResponsePayload, ToolError>
    {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.project.create", payload).await
    }

    async fn project_update(
        &self,
        payload: nession_protocol::contracts::project::v1::ProjectUpdatePayload,
    ) -> Result<nession_protocol::contracts::project::v1::ProjectUpdateResponsePayload, ToolError>
    {
        let key = ResourceKey::Project(payload.project_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(self.handler.clone(), "server.project.update", payload),
        )
        .await
    }

    async fn project_location_create(
        &self,
        payload: nession_protocol::contracts::project::v1::ProjectLocationCreatePayload,
    ) -> Result<
        nession_protocol::contracts::project::v1::ProjectLocationCreateResponsePayload,
        ToolError,
    > {
        let key = ResourceKey::Project(payload.project_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(
                self.handler.clone(),
                "server.project.location.create",
                payload,
            ),
        )
        .await
    }

    async fn project_location_update(
        &self,
        payload: nession_protocol::contracts::project::v1::ProjectLocationUpdatePayload,
    ) -> Result<
        nession_protocol::contracts::project::v1::ProjectLocationUpdateResponsePayload,
        ToolError,
    > {
        let key = ResourceKey::Project(payload.project_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(
                self.handler.clone(),
                "server.project.location.update",
                payload,
            ),
        )
        .await
    }

    async fn project_location_observe(
        &self,
        payload: nession_protocol::contracts::project::v1::ProjectLocationObservePayload,
    ) -> Result<
        nession_protocol::contracts::project::v1::ProjectLocationObserveResponsePayload,
        ToolError,
    > {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(
            self.handler.clone(),
            "server.project.location.observe",
            payload,
        )
        .await
    }

    async fn create_project_session(
        &self,
        payload: ClientSessionCreatePayload,
    ) -> Result<ClientSessionCreateResponsePayload, ToolError> {
        let key = ResourceKey::Session(format!("{}:{}", payload.agent_id, payload.name));
        let payload =
            nession_protocol::contracts::session::v2::ScopedSessionCreate::try_from(payload)
                .map_err(ToolError::invalid_argument)?;
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(self.handler.clone(), "server.session.create", payload),
        )
        .await
    }

    async fn env_list(&self) -> Result<ClientEnvListResponsePayload, ToolError> {
        dispatch_typed(self.handler.clone(), "server.env.list", json!({})).await
    }

    async fn env_get(
        &self,
        payload: ClientEnvGetPayload,
    ) -> Result<ClientEnvGetResponsePayload, ToolError> {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.env.get", payload).await
    }

    async fn env_write(
        &self,
        payload: ClientEnvWritePayload,
    ) -> Result<ClientEnvWriteResponsePayload, ToolError> {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.env.write", payload).await
    }

    async fn env_delete(
        &self,
        payload: ClientEnvDeletePayload,
    ) -> Result<ClientEnvDeleteResponsePayload, ToolError> {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.env.delete", payload).await
    }

    async fn session_env_binding_get(
        &self,
        payload: ClientSessionEnvBindingGetPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(
            self.handler.clone(),
            "server.session.env.binding.get",
            payload,
        )
        .await
    }

    async fn session_env_binding_set(
        &self,
        payload: ClientSessionEnvBindingSetPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(
            self.handler.clone(),
            "server.session.env.binding.set",
            payload,
        )
        .await
    }

    async fn session_env_binding_reapply(
        &self,
        payload: ClientSessionEnvBindingReapplyPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(
            self.handler.clone(),
            "server.session.env.binding.reapply",
            payload,
        )
        .await
    }

    async fn image_library_list(
        &self,
        payload: nession_protocol::contracts::image::v1::ImageLibraryListPayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImageLibraryListResponsePayload, ToolError>
    {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.image.library.list", payload).await
    }

    async fn image_library_get(
        &self,
        payload: nession_protocol::contracts::image::v1::ImageLibraryGetPayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImageLibraryGetResponsePayload, ToolError>
    {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.image.library.get", payload).await
    }

    async fn image_pull_resolve(
        &self,
        payload: nession_protocol::contracts::image::v1::ImagePullResolvePayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullResolveResponsePayload, ToolError>
    {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.image.pull.resolve", payload).await
    }

    async fn image_pull_submit(
        &self,
        payload: nession_protocol::contracts::image::v1::ImagePullSubmitPayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullSubmitResponsePayload, ToolError>
    {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.image.pull.submit", payload).await
    }

    async fn image_pull_get(
        &self,
        operation_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullGetResponsePayload, ToolError>
    {
        let payload = serde_json::json!({ "operation_id": operation_id });
        dispatch_typed(self.handler.clone(), "server.image.pull.get", payload).await
    }

    async fn image_pull_policy_get(
        &self,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullPolicyGetResponsePayload, ToolError>
    {
        dispatch_typed(
            self.handler.clone(),
            "server.image.pull.policy.get",
            serde_json::json!({}),
        )
        .await
    }

    async fn work_list(
        &self,
        payload: nession_protocol::contracts::work::v1::WorkListPayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkListResponsePayload, ToolError> {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.work.list", payload).await
    }

    async fn work_get(
        &self,
        payload: nession_protocol::contracts::work::v1::WorkGetPayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkGetResponsePayload, ToolError> {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.work.get", payload).await
    }

    async fn work_create(
        &self,
        payload: nession_protocol::contracts::work::v1::WorkCreatePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkCreateResponsePayload, ToolError> {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.work.create", payload).await
    }

    async fn work_update(
        &self,
        payload: nession_protocol::contracts::work::v1::WorkUpdatePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkUpdateResponsePayload, ToolError> {
        let key = ResourceKey::Work(payload.work_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(self.handler.clone(), "server.work.update", payload),
        )
        .await
    }

    async fn work_binding_list(
        &self,
        payload: nession_protocol::contracts::work::v1::WorkBindingListPayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkBindingListResponsePayload, ToolError>
    {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.work.binding.list", payload).await
    }

    async fn work_binding_create(
        &self,
        payload: nession_protocol::contracts::work::v1::WorkBindingCreatePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkBindingCreateResponsePayload, ToolError>
    {
        let key = ResourceKey::WorkBinding(format!(
            "{}:{}",
            payload.work_ref_kind.as_str(),
            payload.work_ref_key.trim().to_ascii_lowercase()
        ));
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(self.handler.clone(), "server.work.binding.create", payload),
        )
        .await
    }

    async fn work_binding_update(
        &self,
        payload: nession_protocol::contracts::work::v1::WorkBindingUpdatePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkBindingUpdateResponsePayload, ToolError>
    {
        let key = ResourceKey::WorkBinding(payload.binding_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(self.handler.clone(), "server.work.binding.update", payload),
        )
        .await
    }

    async fn work_binding_delete(
        &self,
        payload: nession_protocol::contracts::work::v1::WorkBindingDeletePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkBindingDeleteResponsePayload, ToolError>
    {
        let key = ResourceKey::WorkBinding(payload.binding_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(self.handler.clone(), "server.work.binding.delete", payload),
        )
        .await
    }

    async fn worker_list(
        &self,
        payload: nession_protocol::contracts::worker::v1::WorkerListPayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerListResponsePayload, ToolError> {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.worker.list", payload).await
    }

    async fn worker_get(
        &self,
        payload: nession_protocol::contracts::worker::v1::WorkerGetPayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerGetResponsePayload, ToolError> {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.worker.get", payload).await
    }

    async fn worker_create(
        &self,
        payload: nession_protocol::contracts::worker::v1::WorkerCreatePayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerMutationResponsePayload, ToolError>
    {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.worker.create", payload).await
    }

    async fn worker_update(
        &self,
        payload: nession_protocol::contracts::worker::v1::WorkerUpdatePayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerMutationResponsePayload, ToolError>
    {
        let key = ResourceKey::Worker(payload.worker_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(self.handler.clone(), "server.worker.update", payload),
        )
        .await
    }

    async fn worker_run(
        &self,
        payload: nession_protocol::contracts::worker::v1::WorkerRunPayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerRunResponsePayload, ToolError> {
        let key = ResourceKey::Worker(payload.worker_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(self.handler.clone(), "server.worker.run", payload),
        )
        .await
    }

    async fn timer_list(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerListPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerListResponsePayload, ToolError> {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.timer.list", payload).await
    }

    async fn timer_get(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerGetPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerGetResponsePayload, ToolError> {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.timer.get", payload).await
    }

    async fn timer_create(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerCreatePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ToolError>
    {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.timer.create", payload).await
    }

    async fn timer_update(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerUpdatePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ToolError>
    {
        let key = ResourceKey::Timer(payload.timer_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(self.handler.clone(), "server.timer.update", payload),
        )
        .await
    }

    async fn timer_pause(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerPausePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ToolError>
    {
        let key = ResourceKey::Timer(payload.timer_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(self.handler.clone(), "server.timer.pause", payload),
        )
        .await
    }

    async fn timer_resume(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerResumePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ToolError>
    {
        let key = ResourceKey::Timer(payload.timer_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(self.handler.clone(), "server.timer.resume", payload),
        )
        .await
    }

    async fn timer_trigger(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerTriggerNowPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerTriggerNowResponsePayload, ToolError>
    {
        let key = ResourceKey::Timer(payload.timer_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(self.handler.clone(), "server.timer.trigger", payload),
        )
        .await
    }

    async fn timer_assignments(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerAssignmentsPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerAssignmentsResponsePayload, ToolError>
    {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.timer.assignments", payload).await
    }

    async fn timer_runs(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerRunsListPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerRunsListResponsePayload, ToolError>
    {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.timer.runs", payload).await
    }

    async fn timer_run_timeline(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerRunTimelinePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerRunTimelineResponsePayload, ToolError>
    {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.timer.run-timeline", payload).await
    }

    async fn timer_run_log(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerRunLogPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerRunLogResponsePayload, ToolError> {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.timer.run-log", payload).await
    }

    async fn timer_keep_session(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerKeepSessionPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerKeepSessionResponsePayload, ToolError>
    {
        let key = ResourceKey::Timer(payload.timer_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(self.handler.clone(), "server.timer.keep-session", payload),
        )
        .await
    }

    async fn timer_cancel_run(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerCancelRunPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerCancelRunResponsePayload, ToolError>
    {
        let key = ResourceKey::Timer(payload.timer_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(self.handler.clone(), "server.timer.cancel-run", payload),
        )
        .await
    }

    async fn memory_status(
        &self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryStatusPayload,
    ) -> Result<nession_protocol::contracts::memory::v1::ServerMemoryStatusResponsePayload, ToolError>
    {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.memory.status", payload).await
    }

    async fn memory_search(
        &self,
        payload: nession_protocol::contracts::memory::v1::ServerMemorySearchPayload,
    ) -> Result<nession_protocol::contracts::memory::v1::ServerMemorySearchResponsePayload, ToolError>
    {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.memory.search", payload).await
    }

    async fn memory_retrieve(
        &self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryRetrievePayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRetrieveResponsePayload,
        ToolError,
    > {
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.memory.retrieve", payload).await
    }

    async fn memory_record_stage(
        &self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordStagePayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload,
        ToolError,
    > {
        let key = ResourceKey::MemoryAgent(payload.agent_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(self.handler.clone(), "server.memory.record.stage", payload),
        )
        .await
    }

    async fn memory_record_promote(
        &self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordPromotePayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload,
        ToolError,
    > {
        let key = ResourceKey::MemoryAgent(payload.agent_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(
                self.handler.clone(),
                "server.memory.record.promote",
                payload,
            ),
        )
        .await
    }

    async fn memory_record_resolve(
        &self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordResolvePayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload,
        ToolError,
    > {
        let key = ResourceKey::MemoryAgent(payload.agent_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(
                self.handler.clone(),
                "server.memory.record.resolve",
                payload,
            ),
        )
        .await
    }

    async fn memory_record_retract(
        &self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordRetractPayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRecordRetractResponsePayload,
        ToolError,
    > {
        let key = ResourceKey::MemoryAgent(payload.agent_id.clone());
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        run_keyed(
            &self.mutations,
            key,
            dispatch_typed(
                self.handler.clone(),
                "server.memory.record.retract",
                payload,
            ),
        )
        .await
    }
}

struct ServerNodeBackend {
    handler: ConnectionHandler,
    agent_registry: Arc<AgentRegistry>,
    /// The Server's validated contribution catalog and broker route (#3778).
    extension_tools: Arc<crate::server::extension_tools::ExtensionToolCatalog>,
    /// The runtime's keyed mutation lane. A node create/kill is ordered against
    /// a cluster `server.session.create`/`kill` of the same Session, because
    /// both name the same registry resource.
    mutations: Arc<KeyedLane<ResourceKey>>,
}

async fn run_keyed<T, F>(
    mutations: &Arc<KeyedLane<ResourceKey>>,
    key: ResourceKey,
    work: F,
) -> Result<T, ToolError>
where
    T: Send + 'static,
    F: std::future::Future<Output = Result<T, ToolError>> + Send + 'static,
{
    let (reply, result) = tokio::sync::oneshot::channel();
    let (request, admission) = PendingMutation::new();
    let mut lanes = Lanes::shared(
        DEFAULT_QUERY_CONCURRENCY,
        Arc::clone(mutations),
        DEFAULT_MUTATIONS_IN_FLIGHT,
        LANE_LABEL,
    );
    if let Err(error) = lanes
        .try_key(
            key,
            Box::pin(async move {
                // An expired MCP request must not start its queued mutation.
                // Once admitted to execution, let the owner finish it; the
                // caller may receive an indeterminate timeout instead.
                if admission.try_begin() {
                    let _ = reply.send(work.await);
                }
            }),
        )
        .await
    {
        return Err(match error {
            AdmitError::Saturated => ToolError::backend(
                "the Server's mutation lane is at its execution bound; retry the request",
            ),
            AdmitError::Closed => ToolError::backend("the Server's mutation lane is closed"),
        });
    }
    let outcome = result
        .await
        .map_err(|_| ToolError::backend("the Server's mutation lane ended before answering"))?;
    drop(request);
    outcome
}

impl ServerNodeBackend {
    async fn require_online(&self, agent_id: &str) -> Result<(), ToolError> {
        match self.agent_registry.get(agent_id).await {
            Some(agent) if agent.status == AgentStatus::Online => Ok(()),
            Some(agent) => Err(ToolError::unavailable(format!(
                "Agent '{agent_id}' is {}",
                agent_status(&agent.status)
            ))),
            None => Err(ToolError::not_found(format!(
                "Agent '{agent_id}' is not in the registry"
            ))),
        }
    }
}

fn map_agent_error(error: String) -> ToolError {
    if error.starts_with("Timeout") {
        ToolError::timeout(error)
    } else {
        ToolError::unavailable(error)
    }
}

/// Turn a routed Server refusal into the stable Tool error (#4860).
///
/// A classified refusal keeps its kind; a legacy unclassified one keeps the
/// backend mapping, and the fallback sentence is only used when the Server
/// gave no message at all.
fn delivered_refusal(
    error: Option<String>,
    error_kind: Option<String>,
    fallback: &str,
) -> ToolError {
    let message = error.unwrap_or_else(|| fallback.to_string());
    match error_kind {
        Some(kind) => ToolError::new(ToolErrorKind::from_wire(&kind), message),
        None => ToolError::backend(message),
    }
}

#[async_trait::async_trait]
impl NodeBackend for ServerNodeBackend {
    async fn agent_image_mount(
        &self,
        payload: nession_protocol::contracts::image::v1::ClientAgentImageMountPayload,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageMountResponse, ToolError> {
        self.require_online(&payload.agent_id).await?;
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.agent.image.mount", payload).await
    }

    async fn agent_image_unmount(
        &self,
        payload: nession_protocol::contracts::image::v1::ClientAgentImageUnmountPayload,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageUnmountResponse, ToolError> {
        self.require_online(&payload.agent_id).await?;
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.agent.image.unmount", payload).await
    }

    async fn agent_image_mounts(
        &self,
        agent_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageMountsResponse, ToolError> {
        self.require_online(agent_id).await?;
        let payload = serde_json::json!({ "agent_id": agent_id });
        dispatch_typed(self.handler.clone(), "server.agent.image.mounts", payload).await
    }

    async fn agent_image_operation(
        &self,
        agent_id: &str,
        operation_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageOperationResponse, ToolError>
    {
        self.require_online(agent_id).await?;
        let payload = serde_json::json!({
            "agent_id": agent_id,
            "operation_id": operation_id,
        });
        dispatch_typed(
            self.handler.clone(),
            "server.agent.image.operation",
            payload,
        )
        .await
    }

    async fn session_image_mount(
        &self,
        agent_id: &str,
        payload: nession_protocol::contracts::session::v1::ClientSessionImageMountPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageMountResponse, ToolError>
    {
        self.require_online(agent_id).await?;
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.session.image.mount", payload).await
    }

    async fn session_image_unmount(
        &self,
        agent_id: &str,
        payload: nession_protocol::contracts::session::v1::ClientSessionImageUnmountPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageUnmountResponse, ToolError>
    {
        self.require_online(agent_id).await?;
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(
            self.handler.clone(),
            "server.session.image.unmount",
            payload,
        )
        .await
    }

    async fn session_image_mounts(
        &self,
        agent_id: &str,
        payload: nession_protocol::contracts::session::v1::ClientSessionImageMountsPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageMountsResponse, ToolError>
    {
        self.require_online(agent_id).await?;
        let payload =
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?;
        dispatch_typed(self.handler.clone(), "server.session.image.mounts", payload).await
    }

    async fn list_sessions(&self, agent_id: &str) -> Result<SessionListOutput, ToolError> {
        self.require_online(agent_id).await?;
        let listed = match dispatch_typed::<ServerSessionListReply>(
            self.handler.clone(),
            "server.session.list",
            json!({"agent_id": agent_id, "force": false, "observe_live": true}),
        )
        .await?
        {
            ServerSessionListReply::Listed(listed) => listed,
            ServerSessionListReply::Refused(SessionRefusal {
                status,
                message,
                error_kind,
            }) => return Err(session_refusal_to_tool_error(status, message, error_kind)),
        };
        Ok(SessionListOutput::from_web_sessions(
            &listed.sessions,
            listed.stale_agents,
        ))
    }

    async fn create_session(
        &self,
        agent_id: &str,
        name: &str,
        working_dir: Option<&str>,
        initial_metadata: Option<&SessionInitialMetadata>,
        parent: Option<&SessionRef>,
    ) -> Result<SessionCreatedOutput, ToolError> {
        self.require_online(agent_id).await?;
        let handler = self.handler.clone();
        let target = agent_id.to_string();
        let session_name = name.to_string();
        let working_dir = working_dir.map(str::to_owned);
        let initial_metadata = initial_metadata.cloned();
        let requested_parent = parent.cloned();
        let parent = parent.cloned();
        let response = run_keyed(
            &self.mutations,
            ResourceKey::Session(format!("{agent_id}:{name}")),
            async move {
                handler
                    .agent_command_with_timeout(
                        &target,
                        "agent.session.create",
                        json!({
                            "name": session_name,
                            // Placeholders the Agent ignores: it creates at
                            // its own release-selected width.
                            "width": 80,
                            "height": 24,
                            "working_dir": working_dir,
                            "env_snapshots": [],
                            "binding_profiles": [],
                            "binding_revision": null,
                            // Initial work context committed with the
                            // create by the Agent (#4081).
                            "initial_metadata": initial_metadata,
                            // Declared parent association (#4729).
                            "parent": parent,
                        }),
                        std::time::Duration::from_secs(35),
                    )
                    .await
                    .map_err(map_agent_error)
            },
        )
        .await?;
        if response.get("success").and_then(Value::as_bool) != Some(true) {
            let message = response
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("the Agent refused the create");
            return Err(ToolError::backend(message.to_string()));
        }
        let warnings: Vec<String> =
            serde_json::from_value(response.get("warnings").cloned().unwrap_or(json!([])))
                .map_err(|error| {
                    ToolError::backend(format!(
                        "the Agent's create warnings do not match their typed contract: {error}"
                    ))
                })?;
        let instance_id = response
            .get("instance_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        let committed_parent: Option<SessionRef> = response
            .get("parent")
            .filter(|value| !value.is_null())
            .cloned()
            .map(|value| {
                serde_json::from_value(value).map_err(|error| {
                    ToolError::backend(format!(
                        "the Agent's committed parent does not match its typed contract: {error}"
                    ))
                })
            })
            .transpose()?;
        if let Some(requested) = requested_parent.as_ref() {
            if committed_parent.as_ref() != Some(requested) {
                return Err(ToolError::backend(format!(
                    "Session '{agent_id}:{name}' was created, but the requested parent association could not be confirmed. Read the Agent's Sessions before retrying; do not create the Session again."
                )));
            }
        }
        let metadata: Option<SessionMetadata> = response
            .get("metadata")
            .filter(|value| !value.is_null())
            .cloned()
            .map(|value| {
                serde_json::from_value(value).map_err(|error| {
                    ToolError::backend(format!(
                        "the Agent's committed metadata does not match its typed contract: {error}"
                    ))
                })
            })
            .transpose()?;
        Ok(SessionCreatedOutput {
            name: response
                .get("session_name")
                .and_then(Value::as_str)
                .unwrap_or(name)
                .to_string(),
            warnings,
            instance_id,
            metadata,
            parent: committed_parent,
        })
    }

    async fn kill_session(
        &self,
        agent_id: &str,
        name: &str,
        expected_instance_id: &str,
    ) -> Result<SessionKillResponse, ToolError> {
        self.require_online(agent_id).await?;
        let handler = self.handler.clone();
        let target = agent_id.to_string();
        let session_name = name.to_string();
        let expected = expected_instance_id.to_string();
        let response = run_keyed(
            &self.mutations,
            ResourceKey::Session(format!("{agent_id}:{name}")),
            async move {
                handler
                    .agent_command_with_timeout(
                        &target,
                        "agent.session.kill",
                        // The precondition rides the canonical command; the
                        // Agent enforces it in its keyed mutation lane (#4302).
                        json!({
                            "name": session_name,
                            "expected_instance_id": expected,
                        }),
                        std::time::Duration::from_secs(35),
                    )
                    .await
                    .map_err(map_agent_error)
            },
        )
        .await?;
        if response.get("success").and_then(Value::as_bool) != Some(true) {
            let message = response
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("the Agent refused the kill");
            // The Agent's guarded refusal classifies itself; an unclassified
            // failure keeps the legacy backend mapping.
            return Err(match response.get("error_kind").and_then(Value::as_str) {
                Some(kind) => ToolError::new(ToolErrorKind::from_wire(kind), message.to_string()),
                None => ToolError::backend(message.to_string()),
            });
        }
        Ok(SessionKillResponse {
            name: name.to_string(),
        })
    }

    async fn capture_session(
        &self,
        agent_id: &str,
        request: SessionCapturePayload,
    ) -> Result<SessionCaptureResponse, ToolError> {
        self.require_online(agent_id).await?;
        // Route through the canonical `server.session.capture` unit, exactly as
        // a Web or CLI caller does; the Server authorizes and the Agent snapshots.
        let reply = dispatch_typed::<WebSessionCaptureResponse>(
            self.handler.clone(),
            "server.session.capture",
            serde_json::to_value(ClientSessionCapturePayload {
                session_id: format!("{agent_id}:{}", request.name),
                expected_instance_id: request.expected_instance_id,
                mode: request.mode,
                history_lines: request.history_lines,
            })
            .map_err(|error| ToolError::backend(error.to_string()))?,
        )
        .await?;
        if !reply.success {
            return Err(delivered_refusal(
                reply.error,
                reply.error_kind,
                "the Server refused the capture",
            ));
        }
        reply.capture.ok_or_else(|| {
            ToolError::backend("the Server reported success for a capture without a snapshot")
        })
    }

    async fn input_session(
        &self,
        agent_id: &str,
        request: SessionInputPayload,
    ) -> Result<SessionInputResponse, ToolError> {
        self.require_online(agent_id).await?;
        let reply = dispatch_typed::<WebSessionInputResponse>(
            self.handler.clone(),
            "server.session.input",
            serde_json::to_value(ClientSessionInputPayload {
                session_id: format!("{agent_id}:{}", request.name),
                expected_instance_id: request.expected_instance_id,
                actions: request.actions,
                take_control: request.take_control,
            })
            .map_err(|error| ToolError::backend(error.to_string()))?,
        )
        .await?;
        if !reply.success {
            return Err(delivered_refusal(
                reply.error,
                reply.error_kind,
                "the Server refused the input",
            ));
        }
        reply.input.ok_or_else(|| {
            ToolError::backend("the Server reported success for input without a receipt")
        })
    }

    async fn get_session_metadata(
        &self,
        agent_id: &str,
        name: &str,
    ) -> Result<SessionMetadataResponse, ToolError> {
        self.require_online(agent_id).await?;
        // Route through the same `server.session.metadata.get` unit the Web
        // uses; the Server authorizes and the Agent answers.
        dispatch_typed::<SessionMetadataResponse>(
            self.handler.clone(),
            "server.session.metadata.get",
            serde_json::to_value(WebSessionMetadataGetPayload {
                session_id: format!("{agent_id}:{name}"),
            })
            .map_err(|error| ToolError::backend(error.to_string()))?,
        )
        .await
    }

    async fn update_session_metadata(
        &self,
        agent_id: &str,
        request: SessionMetadataPatchPayload,
    ) -> Result<SessionMetadataResponse, ToolError> {
        self.require_online(agent_id).await?;
        let payload = WebSessionMetadataPatchPayload {
            session_id: format!("{agent_id}:{}", request.name),
            expected_instance_id: request.expected_instance_id,
            expected_revision: request.expected_revision,
            patch: request.patch,
        };
        dispatch_typed::<SessionMetadataResponse>(
            self.handler.clone(),
            "server.session.metadata.patch",
            serde_json::to_value(payload).map_err(|error| ToolError::backend(error.to_string()))?,
        )
        .await
    }

    async fn call_extension_tool(
        &self,
        agent_id: &str,
        tool: &str,
        arguments: serde_json::Map<String, Value>,
    ) -> Result<Value, ToolError> {
        self.extension_tools.call(agent_id, tool, arguments).await
    }

    async fn call_extension_tool_reply(
        &self,
        agent_id: &str,
        tool: &str,
        arguments: serde_json::Map<String, Value>,
    ) -> Result<nession_mcp::tool::ToolReply, ToolError> {
        self.extension_tools
            .call_reply(agent_id, tool, arguments)
            .await
    }
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or_default())
        .unwrap_or_default()
}

fn agent_status(status: &AgentStatus) -> &'static str {
    match status {
        AgentStatus::Online => "online",
        AgentStatus::Offline => "offline",
        AgentStatus::Degraded => "degraded",
    }
}
