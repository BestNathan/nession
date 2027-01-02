//! Backends for hosts that are not the Server or Agent themselves (`#3264`).
//!
//! Two consumers exist:
//!
//! * the standalone `nession-mcp` binary, which has no local Server or Agent;
//! * an Agent-embedded host, whose Server-owned discovery reuses the Server it
//!   already reports to.
//!
//! Both go through [`nession_client`], the canonical consumer boundary. A
//! connection is opened for **one tool call** and closed with it. That is a
//! deliberate simplification: concurrent calls are independent (no reply can
//! be correlated against another call's request), costs one WebSocket
//! handshake per call, and keeps a failed call from poisoning a long-lived
//! socket.
//!
//! ## Routing rule
//!
//! Agent-owned Session tools reached from a standalone host go **through the
//! Server's canonical Agent route** ([`ServerRoutedNodeBackend`]) by default:
//! the Server authenticates, authorizes, resolves and routes to the named
//! Agent, and Nession has exactly one management path. An operator may instead
//! configure an explicit direct-Agent backend; there is no implicit fallback
//! between the two.

use async_trait::async_trait;
use nession_client::{AgentConnection, ClientConfig, ClientConnection, ClientError};
use nession_protocol::contracts::agent::v1::{AgentListReply, AgentRefusal, WebAgentsListResponse};
use nession_protocol::contracts::env::v1::{
    ClientEnvDeletePayload, ClientEnvDeleteResponsePayload, ClientEnvGetPayload,
    ClientEnvGetResponsePayload, ClientEnvListResponsePayload, ClientEnvWritePayload,
    ClientEnvWriteResponsePayload,
};
use nession_protocol::contracts::mcp::v1::{
    validate_tool_content_blocks, McpToolCallReply, McpToolManifest,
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
    SessionKillResponse, SessionMetadataPatchPayload, SessionMetadataResponse, SessionRef,
    SessionRefusal, WebSessionMetadataPatchPayload, WebSessionsListResponse,
};
use serde_json::Map;
use std::time::Duration;
use tracing::debug;

use crate::backend::{ClusterBackend, McpCapabilitySnapshot, NodeBackend};
use crate::error::{ToolError, ToolErrorKind};
use crate::tools::nession_agent_create_session::SessionCreatedOutput;
use crate::tools::nession_agent_list_sessions::SessionListOutput;

/// How long to wait for the Server's authentication handshake.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// A Server-backed cluster backend.
#[derive(Clone)]
pub struct RemoteClusterBackend {
    endpoint: String,
    auth_token: String,
    request_timeout: Duration,
}

impl RemoteClusterBackend {
    /// Build a backend for one Server endpoint.
    pub fn new(endpoint: impl Into<String>, auth_token: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            auth_token: auth_token.into(),
            request_timeout: nession_client::DEFAULT_REQUEST_TIMEOUT,
        }
    }

    /// Override the per-call request deadline.
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    async fn connect(&self) -> Result<ClientConnection, ToolError> {
        connect_server(&self.endpoint, &self.auth_token, self.request_timeout).await
    }

    async fn close(connection: ClientConnection) {
        close_server(connection).await;
    }

    /// One exact verified Skill package from the Server's store (`#4768`).
    ///
    /// The standalone host publishes the capabilities its Server verified; the
    /// bytes come from the Server's cache, never from this host's build or a
    /// local filesystem.
    pub async fn mcp_skill_package(
        &self,
        owner_id: &str,
        root_name: &str,
        owner_version: &str,
        content_digest: &str,
    ) -> Result<nession_protocol::contracts::mcp::v1::McpSkillPackagePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .get_mcp_skill(owner_id, root_name, owner_version, content_digest)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        match (reply.success, reply.package, reply.error) {
            (true, Some(package), _) => Ok(package),
            (false, _, Some(error)) => Err(ToolError::new(
                ToolErrorKind::from_wire(&error.kind),
                error.message,
            )),
            (true, None, _) => Err(ToolError::backend(
                "the Server reported success for a Skill package without one",
            )),
            (false, _, None) => Err(ToolError::backend(
                "the Server refused a Skill package without a reason",
            )),
        }
    }

    /// The Server's validated Extension contribution manifest (`#3778`).
    ///
    /// A standalone host advertises exactly what the Server would; the unit is
    /// authenticated with the same Server token the cluster backend uses.
    pub async fn mcp_tool_manifest(&self) -> Result<McpToolManifest, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .list_mcp_tools()
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply.manifest)
    }
}

#[async_trait]
impl ClusterBackend for RemoteClusterBackend {
    async fn list_agents(&self) -> Result<WebAgentsListResponse, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection.list_agents().await.map_err(map_client_error)?;
        Self::close(connection).await;
        match reply {
            AgentListReply::Listed(listed) => Ok(listed),
            AgentListReply::Refused(AgentRefusal { status, message }) => {
                Err(refusal_error(status, message))
            }
        }
    }

    async fn mcp_capabilities(&self) -> Result<Option<McpCapabilitySnapshot>, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .list_mcp_tools()
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        // A pre-#4825 Server omits the rows; that is "no capability view", not
        // "every target is unsupported".
        if reply.capabilities.is_empty() {
            return Ok(None);
        }
        Ok(Some(McpCapabilitySnapshot {
            agents: reply.capabilities,
            revision: reply.capability_revision,
        }))
    }

    async fn list_sessions(
        &self,
        agent_id: Option<&str>,
        force: bool,
    ) -> Result<WebSessionsListResponse, ToolError> {
        let mut connection = self.connect().await?;
        let reply = list_server_sessions(&mut connection, agent_id, force).await;
        Self::close(connection).await;
        reply
    }

    async fn project_list(&self) -> Result<ProjectListResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection.project_list().await.map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn project_get(
        &self,
        payload: ProjectGetPayload,
    ) -> Result<ProjectGetResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .project_get(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn project_create(
        &self,
        payload: nession_protocol::contracts::project::v1::ProjectCreatePayload,
    ) -> Result<nession_protocol::contracts::project::v1::ProjectCreateResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .project_create(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn project_update(
        &self,
        payload: nession_protocol::contracts::project::v1::ProjectUpdatePayload,
    ) -> Result<nession_protocol::contracts::project::v1::ProjectUpdateResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .project_update(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn project_location_create(
        &self,
        payload: nession_protocol::contracts::project::v1::ProjectLocationCreatePayload,
    ) -> Result<
        nession_protocol::contracts::project::v1::ProjectLocationCreateResponsePayload,
        ToolError,
    > {
        let mut connection = self.connect().await?;
        let reply = connection
            .project_location_create(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn project_location_update(
        &self,
        payload: nession_protocol::contracts::project::v1::ProjectLocationUpdatePayload,
    ) -> Result<
        nession_protocol::contracts::project::v1::ProjectLocationUpdateResponsePayload,
        ToolError,
    > {
        let mut connection = self.connect().await?;
        let reply = connection
            .project_location_update(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn project_location_observe(
        &self,
        payload: nession_protocol::contracts::project::v1::ProjectLocationObservePayload,
    ) -> Result<
        nession_protocol::contracts::project::v1::ProjectLocationObserveResponsePayload,
        ToolError,
    > {
        let mut connection = self.connect().await?;
        let reply = connection
            .project_location_observe(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn create_project_session(
        &self,
        payload: ClientSessionCreatePayload,
    ) -> Result<ClientSessionCreateResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let info = connection
            .get_server_info()
            .await
            .map_err(map_client_error)?;
        use nession_client::UnitRequest;
        use nession_protocol::contracts::session::v2::ScopedSessionCreate;
        let supported = info.protocol_manifest.as_ref().is_some_and(|manifest| {
            manifest
                .unit_for_wire(nession_client::wire::SERVER_SESSION_CREATE)
                .is_some_and(|id| {
                    nession_protocol::resolve(id, ScopedSessionCreate::VERSIONS, manifest).is_ok()
                })
        });
        if !supported {
            Self::close(connection).await;
            return Err(ToolError::unsupported("tool_contract_incompatible",
                "This Server has not advertised scoped Session creation. Upgrade the Server before retrying."));
        }
        let reply = connection
            .create_session_payload(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn env_list(&self) -> Result<ClientEnvListResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection.env_list().await.map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn env_get(
        &self,
        payload: ClientEnvGetPayload,
    ) -> Result<ClientEnvGetResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .env_get(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn env_write(
        &self,
        payload: ClientEnvWritePayload,
    ) -> Result<ClientEnvWriteResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .env_write(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn env_delete(
        &self,
        payload: ClientEnvDeletePayload,
    ) -> Result<ClientEnvDeleteResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .env_delete(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn session_env_binding_get(
        &self,
        payload: ClientSessionEnvBindingGetPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .session_env_binding_get(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn session_env_binding_set(
        &self,
        payload: ClientSessionEnvBindingSetPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .session_env_binding_set(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn session_env_binding_reapply(
        &self,
        payload: ClientSessionEnvBindingReapplyPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .session_env_binding_reapply(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn image_library_list(
        &self,
        payload: nession_protocol::contracts::image::v1::ImageLibraryListPayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImageLibraryListResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .list_image_library(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn image_library_get(
        &self,
        payload: nession_protocol::contracts::image::v1::ImageLibraryGetPayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImageLibraryGetResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .get_image_library(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn image_pull_resolve(
        &self,
        payload: nession_protocol::contracts::image::v1::ImagePullResolvePayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullResolveResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .resolve_image_pull(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn image_pull_submit(
        &self,
        payload: nession_protocol::contracts::image::v1::ImagePullSubmitPayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullSubmitResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .submit_image_pull(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn image_pull_get(
        &self,
        operation_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullGetResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .get_image_pull(operation_id)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn image_pull_policy_get(
        &self,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullPolicyGetResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .get_image_pull_policy()
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn work_list(
        &self,
        payload: nession_protocol::contracts::work::v1::WorkListPayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkListResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .work_list(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn work_get(
        &self,
        payload: nession_protocol::contracts::work::v1::WorkGetPayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkGetResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .work_get(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn work_create(
        &self,
        payload: nession_protocol::contracts::work::v1::WorkCreatePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkCreateResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .work_create(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn work_update(
        &self,
        payload: nession_protocol::contracts::work::v1::WorkUpdatePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkUpdateResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .work_update(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn work_binding_list(
        &self,
        payload: nession_protocol::contracts::work::v1::WorkBindingListPayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkBindingListResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .work_binding_list(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn work_binding_create(
        &self,
        payload: nession_protocol::contracts::work::v1::WorkBindingCreatePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkBindingCreateResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .work_binding_create(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn work_binding_update(
        &self,
        payload: nession_protocol::contracts::work::v1::WorkBindingUpdatePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkBindingUpdateResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .work_binding_update(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn work_binding_delete(
        &self,
        payload: nession_protocol::contracts::work::v1::WorkBindingDeletePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkBindingDeleteResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .work_binding_delete(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn worker_list(
        &self,
        payload: nession_protocol::contracts::worker::v1::WorkerListPayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerListResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .worker_list(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn worker_get(
        &self,
        payload: nession_protocol::contracts::worker::v1::WorkerGetPayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerGetResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .worker_get(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn worker_create(
        &self,
        payload: nession_protocol::contracts::worker::v1::WorkerCreatePayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerMutationResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .worker_create(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn worker_update(
        &self,
        payload: nession_protocol::contracts::worker::v1::WorkerUpdatePayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerMutationResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .worker_update(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn worker_run(
        &self,
        payload: nession_protocol::contracts::worker::v1::WorkerRunPayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerRunResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .worker_run(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn timer_list(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerListPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerListResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .timer_list(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn timer_get(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerGetPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerGetResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .timer_get(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn timer_create(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerCreatePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .timer_create(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn timer_update(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerUpdatePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .timer_update(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn timer_pause(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerPausePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .timer_pause(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn timer_resume(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerResumePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .timer_resume(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn timer_trigger(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerTriggerNowPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerTriggerNowResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .timer_trigger(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn timer_assignments(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerAssignmentsPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerAssignmentsResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .timer_assignments(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn timer_runs(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerRunsListPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerRunsListResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .timer_runs(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn timer_run_timeline(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerRunTimelinePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerRunTimelineResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .timer_run_timeline(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn timer_run_log(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerRunLogPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerRunLogResponsePayload, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .timer_run_log(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn timer_keep_session(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerKeepSessionPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerKeepSessionResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .timer_keep_session(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn timer_cancel_run(
        &self,
        payload: nession_protocol::contracts::timer::v1::TimerCancelRunPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerCancelRunResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .timer_cancel_run(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn memory_status(
        &self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryStatusPayload,
    ) -> Result<nession_protocol::contracts::memory::v1::ServerMemoryStatusResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .memory_status(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn memory_search(
        &self,
        payload: nession_protocol::contracts::memory::v1::ServerMemorySearchPayload,
    ) -> Result<nession_protocol::contracts::memory::v1::ServerMemorySearchResponsePayload, ToolError>
    {
        let mut connection = self.connect().await?;
        let reply = connection
            .memory_search(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn memory_retrieve(
        &self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryRetrievePayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRetrieveResponsePayload,
        ToolError,
    > {
        let mut connection = self.connect().await?;
        let reply = connection
            .memory_retrieve(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn memory_record_stage(
        &self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordStagePayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload,
        ToolError,
    > {
        let mut connection = self.connect().await?;
        let reply = connection
            .memory_record_stage(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn memory_record_promote(
        &self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordPromotePayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload,
        ToolError,
    > {
        let mut connection = self.connect().await?;
        let reply = connection
            .memory_record_promote(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn memory_record_resolve(
        &self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordResolvePayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload,
        ToolError,
    > {
        let mut connection = self.connect().await?;
        let reply = connection
            .memory_record_resolve(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn memory_record_retract(
        &self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordRetractPayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRecordRetractResponsePayload,
        ToolError,
    > {
        let mut connection = self.connect().await?;
        let reply = connection
            .memory_record_retract(payload)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }
}

async fn connect_server(
    endpoint: &str,
    auth_token: &str,
    request_timeout: Duration,
) -> Result<ClientConnection, ToolError> {
    let config = ClientConfig {
        server_url: endpoint.to_string(),
        auth_token: auth_token.to_string(),
        request_timeout,
        capabilities: Vec::new(),
    };
    tokio::time::timeout(CONNECT_TIMEOUT, ClientConnection::connect(config))
        .await
        .map_err(|_| ToolError::unavailable("the Nession Server did not answer the handshake"))?
        .map_err(map_client_error)
}

async fn close_server(connection: ClientConnection) {
    if let Err(error) = connection.close().await {
        debug!(%error, "closing an MCP backend connection failed");
    }
}

fn refusal_error(status: String, message: String) -> ToolError {
    ToolError::backend(format!("{status}: {message}"))
}

/// The Server's `server.session.list` union as a successful list or an error.
///
/// Shared by the Server-owned Project query and the Server-routed Agent view:
/// both must interpret the refusal arm the same way, and neither may turn it
/// into an empty list.
async fn list_server_sessions(
    connection: &mut ClientConnection,
    agent_id: Option<&str>,
    force: bool,
) -> Result<WebSessionsListResponse, ToolError> {
    match connection
        .list_sessions_with_force(agent_id, force)
        .await
        .map_err(map_client_error)?
    {
        ServerSessionListReply::Listed(listed) => Ok(listed),
        ServerSessionListReply::Refused(SessionRefusal {
            status,
            message,
            error_kind,
        }) => Err(refusal_error_with_kind(status, message, error_kind)),
    }
}

fn refusal_error_with_kind(
    status: String,
    message: String,
    error_kind: Option<String>,
) -> ToolError {
    if error_kind.as_deref()
        == Some(nession_protocol::contracts::session::v1::SCOPED_SESSION_CAPABILITY_REQUIRED_CODE)
    {
        ToolError::with_reason(
            crate::error::ToolErrorKind::Unsupported,
            nession_protocol::contracts::session::v1::SCOPED_SESSION_CAPABILITY_REQUIRED_CODE,
            message,
        )
    } else {
        refusal_error(status, message)
    }
}

/// Agent-owned Session tools routed through the Server's canonical Agent path.
///
/// This is the standalone default. The Server owns authentication,
/// authorization and routing to the explicitly named Agent; the caller never
/// needs an independently configured direct Agent endpoint, and no request can
/// bypass the Server's policy.
pub struct ServerRoutedNodeBackend {
    endpoint: String,
    auth_token: String,
    request_timeout: Duration,
}

impl ServerRoutedNodeBackend {
    /// Build a Server-routed node backend.
    pub fn new(endpoint: impl Into<String>, auth_token: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            auth_token: auth_token.into(),
            request_timeout: nession_client::DEFAULT_REQUEST_TIMEOUT,
        }
    }

    /// Override the per-call request deadline.
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    async fn connect(&self) -> Result<ClientConnection, ToolError> {
        connect_server(&self.endpoint, &self.auth_token, self.request_timeout).await
    }

    /// Open a Server connection whose registry contains this online Agent.
    ///
    /// The Server is the routing authority, so an unknown or offline target is
    /// refused here rather than turned into an empty registry answer. That is
    /// the same refusal Server-embedded and Agent-embedded give.
    async fn connect_to_agent(&self, agent_id: &str) -> Result<ClientConnection, ToolError> {
        let mut connection = self.connect().await?;
        match connection.list_agents().await.map_err(map_client_error)? {
            AgentListReply::Listed(listed) => {
                let Some(agent) = listed
                    .agents
                    .iter()
                    .find(|agent| agent.agent_id == agent_id)
                else {
                    return Err(ToolError::not_found(format!(
                        "Agent '{agent_id}' is not in the Server registry"
                    )));
                };
                if agent.status != "online" {
                    return Err(ToolError::unavailable(format!(
                        "Agent '{agent_id}' is {}",
                        agent.status
                    )));
                }
                Ok(connection)
            }
            AgentListReply::Refused(AgentRefusal { status, message }) => {
                Err(refusal_error(status, message))
            }
        }
    }
}

#[async_trait]
impl NodeBackend for ServerRoutedNodeBackend {
    async fn agent_image_mount(
        &self,
        payload: nession_protocol::contracts::image::v1::ClientAgentImageMountPayload,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageMountResponse, ToolError> {
        let mut connection = self.connect_to_agent(&payload.agent_id).await?;
        let reply = connection
            .agent_image_mount(payload)
            .await
            .map_err(map_client_error)?;
        close_server(connection).await;
        Ok(reply)
    }

    async fn agent_image_unmount(
        &self,
        payload: nession_protocol::contracts::image::v1::ClientAgentImageUnmountPayload,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageUnmountResponse, ToolError> {
        let mut connection = self.connect_to_agent(&payload.agent_id).await?;
        let reply = connection
            .agent_image_unmount(payload)
            .await
            .map_err(map_client_error)?;
        close_server(connection).await;
        Ok(reply)
    }

    async fn agent_image_mounts(
        &self,
        agent_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageMountsResponse, ToolError> {
        let mut connection = self.connect_to_agent(agent_id).await?;
        let reply = connection
            .agent_image_mounts(agent_id)
            .await
            .map_err(map_client_error)?;
        close_server(connection).await;
        Ok(reply)
    }

    async fn agent_image_operation(
        &self,
        agent_id: &str,
        operation_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageOperationResponse, ToolError>
    {
        let mut connection = self.connect_to_agent(agent_id).await?;
        let reply = connection
            .agent_image_operation(agent_id, operation_id)
            .await
            .map_err(map_client_error)?;
        close_server(connection).await;
        Ok(reply)
    }

    async fn session_image_mount(
        &self,
        agent_id: &str,
        payload: nession_protocol::contracts::session::v1::ClientSessionImageMountPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageMountResponse, ToolError>
    {
        let mut connection = self.connect_to_agent(agent_id).await?;
        let reply = connection
            .session_image_mount(payload)
            .await
            .map_err(map_client_error)?;
        close_server(connection).await;
        Ok(reply)
    }

    async fn session_image_unmount(
        &self,
        agent_id: &str,
        payload: nession_protocol::contracts::session::v1::ClientSessionImageUnmountPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageUnmountResponse, ToolError>
    {
        let mut connection = self.connect_to_agent(agent_id).await?;
        let reply = connection
            .session_image_unmount(payload)
            .await
            .map_err(map_client_error)?;
        close_server(connection).await;
        Ok(reply)
    }

    async fn session_image_mounts(
        &self,
        agent_id: &str,
        payload: nession_protocol::contracts::session::v1::ClientSessionImageMountsPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageMountsResponse, ToolError>
    {
        let mut connection = self.connect_to_agent(agent_id).await?;
        let reply = connection
            .session_image_mounts(payload)
            .await
            .map_err(map_client_error)?;
        close_server(connection).await;
        Ok(reply)
    }

    async fn list_sessions(&self, agent_id: &str) -> Result<SessionListOutput, ToolError> {
        let mut connection = self.connect_to_agent(agent_id).await?;
        let reply = connection.observe_sessions(agent_id).await;
        close_server(connection).await;
        let listed = match reply.map_err(map_client_error)? {
            ServerSessionListReply::Listed(listed) if listed.observed_live == Some(true) => listed,
            ServerSessionListReply::Listed(_) => {
                return Err(ToolError::unavailable(
                    "the Server does not support read-only live Session observation",
                ))
            }
            ServerSessionListReply::Refused(SessionRefusal {
                status,
                message,
                error_kind,
            }) => return Err(refusal_error_with_kind(status, message, error_kind)),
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
        let mut connection = self.connect_to_agent(agent_id).await?;
        // The MCP Tool has no Sandbox parameter; omitting the policy lets the
        // Server's create path apply its default (#2681). Initial metadata
        // rides the same canonical create payload (#4081).
        let reply = connection
            .create_session_in(
                agent_id,
                name,
                working_dir,
                None,
                initial_metadata.cloned(),
                parent.cloned(),
            )
            .await
            .map_err(map_client_error)?;
        close_server(connection).await;
        if !reply.success {
            return Err(ToolError::backend(
                reply
                    .error
                    .unwrap_or_else(|| "the Server refused the create".to_string()),
            ));
        }
        // The same stabilized business payload every hosting adapter returns
        // for this Tool.
        Ok(SessionCreatedOutput {
            name: name.to_string(),
            warnings: reply.warnings,
            instance_id: reply.instance_id,
            metadata: reply.metadata,
            parent: reply.parent,
        })
    }

    async fn kill_session(
        &self,
        agent_id: &str,
        name: &str,
        expected_instance_id: &str,
    ) -> Result<SessionKillResponse, ToolError> {
        let mut connection = self.connect_to_agent(agent_id).await?;
        // The precondition rides the canonical `server.session.kill` payload;
        // the Server forwards it to the Agent that owns the termination (#4302).
        let reply = connection
            .kill_session(&format!("{agent_id}:{name}"), Some(expected_instance_id))
            .await
            .map_err(map_client_error)?;
        close_server(connection).await;
        if !reply.success {
            let message = reply
                .error
                .unwrap_or_else(|| "the Server refused the kill".to_string());
            // A guarded refusal classifies itself; a legacy name-only refusal
            // keeps its unclassified backend mapping.
            return Err(match reply.error_kind {
                Some(kind) => ToolError::new(ToolErrorKind::from_wire(&kind), message),
                None => ToolError::backend(message),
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
        let mut connection = self.connect_to_agent(agent_id).await?;
        // The Server authorizes the Session target and relays the typed request
        // to the owning Agent; the reply is the Agent's own snapshot (#4860).
        let reply = connection
            .capture_session(ClientSessionCapturePayload {
                session_id: format!("{agent_id}:{}", request.name),
                expected_instance_id: request.expected_instance_id,
                mode: request.mode,
                history_lines: request.history_lines,
            })
            .await
            .map_err(map_client_error);
        close_server(connection).await;
        let reply = reply?;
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
        let mut connection = self.connect_to_agent(agent_id).await?;
        let reply = connection
            .input_session(ClientSessionInputPayload {
                session_id: format!("{agent_id}:{}", request.name),
                expected_instance_id: request.expected_instance_id,
                actions: request.actions,
                take_control: request.take_control,
            })
            .await
            .map_err(map_client_error);
        close_server(connection).await;
        let reply = reply?;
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
        let mut connection = self.connect_to_agent(agent_id).await?;
        let reply = connection
            .get_session_metadata(&format!("{agent_id}:{name}"))
            .await
            .map_err(map_client_error);
        close_server(connection).await;
        // A delivered metadata refusal is the owner's answer; the Tool maps its
        // stable kind. Only a transport failure is an Err here.
        reply
    }

    async fn update_session_metadata(
        &self,
        agent_id: &str,
        request: SessionMetadataPatchPayload,
    ) -> Result<SessionMetadataResponse, ToolError> {
        let mut connection = self.connect_to_agent(agent_id).await?;
        let payload = WebSessionMetadataPatchPayload {
            session_id: format!("{agent_id}:{}", request.name),
            expected_instance_id: request.expected_instance_id,
            expected_revision: request.expected_revision,
            patch: request.patch,
        };
        let reply = connection
            .patch_session_metadata(payload)
            .await
            .map_err(map_client_error);
        close_server(connection).await;
        reply
    }

    async fn call_extension_tool(
        &self,
        agent_id: &str,
        tool: &str,
        arguments: Map<String, serde_json::Value>,
    ) -> Result<serde_json::Value, ToolError> {
        self.call_extension_tool_reply(agent_id, tool, arguments)
            .await
            .map(|reply| reply.structured)
    }

    async fn call_extension_tool_reply(
        &self,
        agent_id: &str,
        tool: &str,
        arguments: Map<String, serde_json::Value>,
    ) -> Result<crate::tool::ToolReply, ToolError> {
        let mut connection = self.connect().await?;
        let reply = connection
            .call_mcp_tool(agent_id, tool, serde_json::Value::Object(arguments))
            .await
            .map_err(map_client_error)?;
        close_server(connection).await;
        reply_result(reply)
    }
}

/// An Agent-backed node backend for a standalone MCP host.
///
/// `agent_id` is the configured target. A call naming another Agent is refused
/// rather than silently redirected — the requirement forbids an implicit host
/// fallback, and this is the only place that could invent one.
pub struct RemoteNodeBackend {
    endpoint: String,
    credential: String,
    agent_id: String,
}

impl RemoteNodeBackend {
    /// Build a backend for the one Agent this host may manage.
    pub fn new(
        endpoint: impl Into<String>,
        credential: impl Into<String>,
        agent_id: impl Into<String>,
    ) -> Self {
        Self {
            endpoint: endpoint.into(),
            credential: credential.into(),
            agent_id: agent_id.into(),
        }
    }

    fn ensure_target(&self, agent_id: &str) -> Result<(), ToolError> {
        if agent_id == self.agent_id {
            Ok(())
        } else {
            Err(ToolError::invalid_argument(format!(
                "this MCP host is configured for Agent '{}', not '{agent_id}'",
                self.agent_id
            )))
        }
    }

    async fn connect(&self) -> Result<AgentConnection, ToolError> {
        let connection = tokio::time::timeout(
            CONNECT_TIMEOUT,
            AgentConnection::connect(&self.endpoint, &self.credential),
        )
        .await
        .map_err(|_| ToolError::unavailable("the Agent did not answer the handshake"))?
        .map_err(map_client_error)?;
        Ok(connection)
    }

    async fn close(connection: AgentConnection) {
        if let Err(error) = connection.close().await {
            debug!(%error, "closing an MCP Agent connection failed");
        }
    }
}

#[async_trait]
impl NodeBackend for RemoteNodeBackend {
    async fn agent_image_mount(
        &self,
        payload: nession_protocol::contracts::image::v1::ClientAgentImageMountPayload,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageMountResponse, ToolError> {
        self.ensure_target(&payload.agent_id)?;
        let mut connection = self.connect().await?;
        let reply = connection
            .agent_image_mount(
                nession_protocol::contracts::image::v1::ServerAgentImageMountPayload {
                    request_id: uuid::Uuid::new_v4().to_string(),
                    client_request_id: payload.request_id,
                    image_digest: payload.image_digest,
                    image_ref: payload.image_ref,
                    resolved_manifest_digest: None,
                    grant: None,
                    alias: payload.alias,
                    replace: payload.replace,
                    expected_revision: payload.expected_revision,
                    lifecycle: payload.lifecycle,
                    created_via: payload.created_via,
                },
            )
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn agent_image_unmount(
        &self,
        payload: nession_protocol::contracts::image::v1::ClientAgentImageUnmountPayload,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageUnmountResponse, ToolError> {
        self.ensure_target(&payload.agent_id)?;
        let mut connection = self.connect().await?;
        let reply = connection
            .agent_image_unmount(
                nession_protocol::contracts::image::v1::ServerAgentImageUnmountPayload {
                    request_id: uuid::Uuid::new_v4().to_string(),
                    binding_id: payload.binding_id,
                    client_request_id: payload.request_id,
                    expected_revision: payload.expected_revision,
                },
            )
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn agent_image_mounts(
        &self,
        agent_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageMountsResponse, ToolError> {
        self.ensure_target(agent_id)?;
        let mut connection = self.connect().await?;
        let reply = connection
            .agent_image_mounts()
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn agent_image_operation(
        &self,
        agent_id: &str,
        operation_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageOperationResponse, ToolError>
    {
        self.ensure_target(agent_id)?;
        let mut connection = self.connect().await?;
        let reply = connection
            .agent_image_operation(operation_id)
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn session_image_mounts(
        &self,
        agent_id: &str,
        payload: nession_protocol::contracts::session::v1::ClientSessionImageMountsPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageMountsResponse, ToolError>
    {
        self.ensure_target(agent_id)?;
        let session_name = payload
            .session_id
            .strip_prefix(&format!("{agent_id}:"))
            .unwrap_or(&payload.session_id)
            .to_string();
        let mut connection = self.connect().await?;
        let reply = connection
            .session_image_mounts(
                nession_protocol::contracts::session::v1::ServerSessionImageMountsPayload {
                    request_id: uuid::Uuid::new_v4().to_string(),
                    session_name,
                    expected_instance_id: payload.expected_instance_id,
                },
            )
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn session_image_unmount(
        &self,
        agent_id: &str,
        payload: nession_protocol::contracts::session::v1::ClientSessionImageUnmountPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageUnmountResponse, ToolError>
    {
        self.ensure_target(agent_id)?;
        let session_name = payload
            .session_id
            .strip_prefix(&format!("{agent_id}:"))
            .unwrap_or(&payload.session_id)
            .to_string();
        let mut connection = self.connect().await?;
        let reply = connection
            .session_image_unmount(
                nession_protocol::contracts::session::v1::ServerSessionImageUnmountPayload {
                    request_id: uuid::Uuid::new_v4().to_string(),
                    session_name,
                    expected_instance_id: payload.expected_instance_id,
                    mount_id: payload.mount_id,
                    client_request_id: payload.request_id,
                    expected_revision: payload.expected_revision,
                },
            )
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(reply)
    }

    async fn list_sessions(&self, agent_id: &str) -> Result<SessionListOutput, ToolError> {
        self.ensure_target(agent_id)?;
        let mut connection = self.connect().await?;
        let reply = connection.list_sessions().await.map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(SessionListOutput::from_agent_reply(
            agent_id,
            &reply.sessions,
            reply.stale_agents,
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
        self.ensure_target(agent_id)?;
        let mut connection = self.connect().await?;
        let reply = connection
            .create_session(
                name,
                working_dir,
                initial_metadata.cloned(),
                parent.cloned(),
            )
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        Ok(SessionCreatedOutput {
            name: reply.name,
            warnings: reply.warnings,
            instance_id: reply.instance_id,
            metadata: reply.metadata,
            parent: reply.parent,
        })
    }

    async fn kill_session(
        &self,
        agent_id: &str,
        name: &str,
        expected_instance_id: &str,
    ) -> Result<SessionKillResponse, ToolError> {
        self.ensure_target(agent_id)?;
        let mut connection = self.connect().await?;
        let reply = connection
            .kill_session(name, Some(expected_instance_id))
            .await;
        Self::close(connection).await;
        Ok(reply.map_err(map_direct_kill_error)?)
    }

    async fn capture_session(
        &self,
        agent_id: &str,
        request: SessionCapturePayload,
    ) -> Result<SessionCaptureResponse, ToolError> {
        self.ensure_target(agent_id)?;
        let mut connection = self.connect().await?;
        let reply = connection
            .capture_session(
                &request.name,
                &request.expected_instance_id,
                request.mode,
                request.history_lines,
            )
            .await;
        Self::close(connection).await;
        reply.map_err(map_direct_session_error)
    }

    async fn input_session(
        &self,
        agent_id: &str,
        request: SessionInputPayload,
    ) -> Result<SessionInputResponse, ToolError> {
        self.ensure_target(agent_id)?;
        let mut connection = self.connect().await?;
        let reply = connection
            .input_session(
                &request.name,
                &request.expected_instance_id,
                request.actions,
                request.take_control,
            )
            .await;
        Self::close(connection).await;
        reply.map_err(map_direct_session_error)
    }

    async fn get_session_metadata(
        &self,
        agent_id: &str,
        name: &str,
    ) -> Result<SessionMetadataResponse, ToolError> {
        self.ensure_target(agent_id)?;
        let mut connection = self.connect().await?;
        let reply = connection
            .get_session_metadata(name)
            .await
            .map_err(map_client_error);
        Self::close(connection).await;
        reply
    }

    async fn update_session_metadata(
        &self,
        agent_id: &str,
        request: SessionMetadataPatchPayload,
    ) -> Result<SessionMetadataResponse, ToolError> {
        self.ensure_target(agent_id)?;
        let mut connection = self.connect().await?;
        let reply = connection
            .patch_session_metadata(request)
            .await
            .map_err(map_client_error);
        Self::close(connection).await;
        reply
    }

    async fn call_extension_tool(
        &self,
        agent_id: &str,
        tool: &str,
        arguments: Map<String, serde_json::Value>,
    ) -> Result<serde_json::Value, ToolError> {
        self.call_extension_tool_reply(agent_id, tool, arguments)
            .await
            .map(|reply| reply.structured)
    }

    async fn call_extension_tool_reply(
        &self,
        agent_id: &str,
        tool: &str,
        arguments: Map<String, serde_json::Value>,
    ) -> Result<crate::tool::ToolReply, ToolError> {
        self.ensure_target(agent_id)?;
        let mut connection = self.connect().await?;
        let reply = connection
            .call_mcp_tool(agent_id, tool, serde_json::Value::Object(arguments))
            .await
            .map_err(map_client_error)?;
        Self::close(connection).await;
        reply_result(reply)
    }
}

/// Turn one routed Owner reply into the Tool reply (preserving bounded native
/// MCP content blocks) or the stable refusal.
fn reply_result(reply: McpToolCallReply) -> Result<crate::tool::ToolReply, ToolError> {
    if reply.success {
        let result = reply.result.ok_or_else(|| {
            ToolError::backend("the owning Agent reported success without a Tool result")
        })?;
        if let Err(problem) = validate_tool_content_blocks(&reply.content) {
            return Err(ToolError::backend(format!(
                "the owning Agent returned invalid content blocks: {problem}"
            )));
        }
        let mut tool_reply = crate::tool::ToolReply::from_value(result).with_hints(reply.hints);
        if !tool_reply.is_error {
            for block in reply.content {
                tool_reply = tool_reply.with_content(crate::tool::ToolContent::from(block));
            }
        }
        return Ok(tool_reply);
    }
    let error =
        reply
            .error
            .unwrap_or_else(|| nession_protocol::contracts::mcp::v1::McpToolCallError {
                kind: "backend".to_string(),
                reason: None,
                message: "the owning Agent refused the call without a reason".to_string(),
                field: None,
                condition: None,
                retryable: None,
                remediation: None,
            });
    let kind = ToolErrorKind::from_wire(&error.kind);
    let mapped = match error.reason {
        Some(reason) => ToolError::with_reason(kind, reason, error.message),
        None => ToolError::new(kind, error.message),
    };
    Err(mapped
        .with_diagnostic(
            error.field,
            error.condition,
            error.retryable,
            error.remediation,
        )
        .with_hints(reply.hints))
}

/// Map a direct-Agent kill failure (#4302).
///
/// The guarded kill owner classifies its refusals (`conflict`, `not_found`,
/// `unavailable`) as delivered error codes; those keep their kind and the
/// owner's own sentence. Every other failure keeps the legacy client-error
/// mapping, so a pre-#4302 refusal reads exactly as it did before.
fn map_direct_kill_error(error: ClientError) -> ToolError {
    match error {
        ClientError::AgentRefused { code, message, .. }
            if matches!(code.as_str(), "conflict" | "not_found" | "unavailable") =>
        {
            ToolError::new(ToolErrorKind::from_wire(&code), message)
        }
        other => map_client_error(other),
    }
}

/// Map a direct-Agent capture/input failure (#4860).
///
/// These owners classify every refusal they deliver (`invalid`, `conflict`,
/// `not_found`, `unavailable`); those keep their kind and the owner's own
/// sentence. A transport failure keeps the shared client mapping.
fn map_direct_session_error(error: ClientError) -> ToolError {
    match error {
        ClientError::AgentRefused { code, message, .. }
            if matches!(
                code.as_str(),
                "invalid" | "conflict" | "not_found" | "unavailable"
            ) =>
        {
            ToolError::new(ToolErrorKind::from_wire(&code), message)
        }
        other => map_client_error(other),
    }
}

/// Turn a routed Server refusal into the stable Tool error.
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

fn map_client_error(error: ClientError) -> ToolError {
    match error {
        ClientError::InvalidRequest(reason) => ToolError::invalid_argument(reason),
        ClientError::Connect { .. }
        | ClientError::Closed { .. }
        | ClientError::Transport { .. } => ToolError::unavailable(error.to_string()),
        ClientError::Timeout { .. } => ToolError::timeout(error.to_string()),
        ClientError::AgentRefused { .. } | ClientError::Auth { .. } => {
            ToolError::backend(error.to_string())
        }
        ClientError::Reply { .. }
        | ClientError::Frame { .. }
        | ClientError::Send { .. }
        | ClientError::UnexpectedReply { .. } => ToolError::backend(error.to_string()),
    }
}
