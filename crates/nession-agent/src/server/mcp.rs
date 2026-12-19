//! The Agent's MCP backends (`#565`).
//!
//! An Agent host is two capabilities in one process:
//!
//! * **Node tools** answer for this Agent's own tmux Session state, using the
//!   same [`SessionManager`] and [`SessionRegistry`] the P2P listener and the
//!   central connection use.
//! * **Cluster tools** reuse the Server this Agent already reports to. When
//!   there is no Server (`server_url` empty — standalone mode), the catalog
//!   still lists them and each call returns a structured "no Server backend"
//!   error. That is deliberate: SC-07 requires local tools to work while the
//!   Server is offline, and a catalog that silently shrinks would hide the
//!   dependency instead of stating it.

use std::sync::Arc;

use nession_mcp::backend::{ClusterBackend, NodeBackend, UnavailableClusterBackend};
use nession_mcp::error::{ToolError, ToolErrorKind};
use nession_mcp::pending_mutation::PendingMutation;
use nession_mcp::provider::McpToolProvider;
use nession_mcp::tools::nession_agent_create_session::SessionCreatedOutput;
use nession_mcp::tools::nession_agent_list_sessions::SessionListOutput;
use nession_mcp::{McpService, ServiceConfig};
use nession_protocol::contracts::session::v1::{
    SessionCapturePayload, SessionCaptureResponse, SessionInitialMetadata, SessionInputPayload,
    SessionInputResponse, SessionKillResponse, SessionListResponse, SessionMetadataPatchPayload,
    SessionMetadataResponse, SessionRef,
};

use crate::config::AgentConfig;
use crate::execution::ResourceKey;
use crate::server::execution::{
    ExecutionLanes, DEFAULT_MUTATIONS_IN_FLIGHT, DEFAULT_QUERY_CONCURRENCY,
};
use crate::session::metadata::{
    attach_session_summaries, error_kind_and_detail, SessionMetadataSnapshot, SessionMetadataStore,
};
use crate::session::registry::SessionRegistry;
use crate::session::service::SessionService;
use crate::tmux::manager::{InitialSessionMetadata, SessionBindingInput, SessionManager};
use nession_runtime::lane::{AdmitError, KeyedLane};

/// The label MCP-originated lane waits carry in logs, so a mutation queued by
/// the endpoint is not mistaken for a peer-to-peer frame's.
const MCP_LANE_LABEL: &str = "mcp ";

/// The borrowed host facts an MCP mount is built from.
///
/// Bundled so the mount signature stays a state description plus the services
/// it reuses, rather than accumulating one scalar per Host capability.
pub(crate) struct McpHost<'a> {
    pub config: &'a AgentConfig,
    /// The resolved durable Agent Token this endpoint verifies (#3440).
    pub agent_token: &'a str,
    pub agent_id: &'a str,
    pub default_working_dir: &'a str,
    pub terminal_cols: u16,
}

/// The Agent runtime's long-lived session services an MCP mount reuses.
///
/// Bundled so the mount signature describes the runtime it shares rather than
/// one parameter per service the endpoint happens to need today.
pub(crate) struct SessionRuntime {
    pub tmux: Arc<SessionManager>,
    pub sessions: Arc<SessionRegistry>,
    pub service: Arc<SessionService>,
}

/// Build the Agent-hosted MCP service when `[mcp] enabled = true`.
///
/// `tool_providers` is the runtime's explicit Extension composition (#3778):
/// the Agent owns which contributions reach the shared endpoint, while the
/// shared catalog owns validation and generation swaps.
pub(crate) fn build(
    host: McpHost<'_>,
    runtime: SessionRuntime,
    mutations: Arc<KeyedLane<ResourceKey>>,
    session_metadata: Arc<SessionMetadataStore>,
    tool_providers: Vec<Arc<dyn McpToolProvider>>,
    session_created: Option<crate::session_created::SharedSessionCreatedHook>,
) -> anyhow::Result<Option<Arc<McpService>>> {
    let McpHost {
        config,
        agent_token,
        agent_id,
        default_working_dir,
        terminal_cols,
    } = host;
    let SessionRuntime {
        tmux,
        sessions,
        service,
    } = runtime;
    if !config.mcp.enabled {
        return Ok(None);
    }
    // Fail closed for a directly constructed config too.
    config.mcp.validate_for_host(agent_token, "agent_token")?;

    let cluster: Arc<dyn ClusterBackend> = if config.server_url.trim().is_empty() {
        Arc::new(UnavailableClusterBackend::new(
            "this Agent is standalone (no server_url); cluster tools need a Nession Server, \
             while the nession_agent_* tools remain available",
        ))
    } else {
        Arc::new(nession_mcp::remote::RemoteClusterBackend::new(
            config.server_url.clone(),
            config.auth_token.clone(),
        ))
    };

    // #4767: an Agent-embedded read that names another Agent (or omits the
    // Agent and asks the host to search) reuses the Server's canonical routing
    // credentials rather than inventing a direct peer route. A standalone
    // Agent has no such route; the call reports that truthfully.
    let remote = (!config.server_url.trim().is_empty()).then(|| {
        Arc::new(nession_mcp::remote::ServerRoutedNodeBackend::new(
            config.server_url.clone(),
            config.auth_token.clone(),
        ))
    });
    let node = Arc::new(AgentNodeBackend {
        agent_id: agent_id.to_string(),
        tmux,
        sessions,
        service,
        default_working_dir: default_working_dir.to_string(),
        terminal_cols,
        mutations,
        session_metadata,
        session_created,
        remote,
    });

    let allowed_hosts =
        config.mcp.allowed_hosts.clone().unwrap_or_else(|| {
            nession_mcp::service::allowed_hosts_for_bind(&config.listen_address)
        });
    let service_config = ServiceConfig {
        path: config.mcp.path.clone(),
        auth_token: nession_protocol::TokenVerifier::new(agent_token),
        allow_query_token: false, // Embedded hosts remain Bearer-only.
        tool_timeout: std::time::Duration::from_secs(config.mcp.tool_timeout_secs),
        max_concurrent_calls: config.mcp.max_concurrent_calls,
        allowed_origins: config.mcp.allowed_origins.clone(),
        allowed_hosts,
        page_size: nession_mcp::protocol::DEFAULT_PAGE_SIZE,
    };
    let service = McpService::with_providers(service_config, cluster, node, tool_providers)?;
    Ok(Some(Arc::new(service)))
}

struct AgentNodeBackend {
    agent_id: String,
    tmux: Arc<SessionManager>,
    sessions: Arc<SessionRegistry>,
    /// The one service that attaches a Session writer (#4860). The embedded
    /// endpoint reuses the same attach policy the P2P listener uses rather
    /// than constructing a backend itself.
    service: Arc<SessionService>,
    default_working_dir: String,
    terminal_cols: u16,
    /// The process's keyed mutation lane, shared with the P2P listener and the
    /// central connection. An MCP create/kill of a Session is ordered against
    /// a terminal client's mutation of the same Session (#565).
    mutations: Arc<KeyedLane<ResourceKey>>,
    /// The Agent's one metadata owner (#4007). The embedded MCP endpoint is
    /// this Session domain's own surface, so it reads and patches the store
    /// directly rather than routing through a wire it also serves.
    session_metadata: Arc<SessionMetadataStore>,
    /// Capability preparation for a Session that now exists (#4073). Composed
    /// only by the runtime; `None` in direct constructions.
    session_created: Option<crate::session_created::SharedSessionCreatedHook>,
    /// Canonical Server-routed access to another Agent's contributed Tools
    /// (#4767). `None` for a standalone Agent.
    remote: Option<Arc<nession_mcp::remote::ServerRoutedNodeBackend>>,
}

impl AgentNodeBackend {
    fn ensure_target(&self, agent_id: &str) -> Result<(), ToolError> {
        if agent_id == self.agent_id {
            Ok(())
        } else {
            Err(ToolError::invalid_argument(format!(
                "this MCP host is Agent '{}', not '{agent_id}'; agent tools require the id of \
                 the node they act on",
                self.agent_id
            )))
        }
    }

    /// Run one mutation on the process's shared keyed lane, keyed by the
    /// Session it names.
    ///
    /// The future must be `'static`: it is queued, not awaited here, so it owns
    /// every Arc and string it touches. The oneshot is what carries the result
    /// back to this request; the lane itself carries nothing.
    async fn run_keyed<T, F>(&self, session_name: &str, work: F) -> Result<T, ToolError>
    where
        T: Send + 'static,
        F: std::future::Future<Output = Result<T, ToolError>> + Send + 'static,
    {
        let (reply, result) = tokio::sync::oneshot::channel();
        let (request, admission) = PendingMutation::new();
        let mut lanes = ExecutionLanes::shared(
            DEFAULT_QUERY_CONCURRENCY,
            Arc::clone(&self.mutations),
            DEFAULT_MUTATIONS_IN_FLIGHT,
            MCP_LANE_LABEL,
        );
        if let Err(error) = lanes
            .try_key(
                ResourceKey::Session(session_name.to_string()),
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
                    "the Agent's mutation lane is at its execution bound; retry the request",
                ),
                AdmitError::Closed => ToolError::backend("the Agent's mutation lane is closed"),
            });
        }
        let outcome = result
            .await
            .map_err(|_| ToolError::backend("the Agent's mutation lane ended before answering"))?;
        drop(request);
        outcome
    }
}

#[async_trait::async_trait]
impl NodeBackend for AgentNodeBackend {
    async fn agent_image_mount(
        &self,
        payload: nession_protocol::contracts::image::v1::ClientAgentImageMountPayload,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageMountResponse, ToolError> {
        self.ensure_target(&payload.agent_id)?;
        let Some(image_mounts) = self.tmux.image_mounts() else {
            return Err(ToolError::unavailable(
                "Agent Image Mount manager is unavailable",
            ));
        };
        Ok(image_mounts
            .mount_agent_binding(crate::session_image_mounts::AgentMountOptions {
                request_id: payload.request_id,
                image_digest: payload.image_digest,
                image_ref: payload.image_ref,
                resolved_manifest_digest: None,
                grant: None,
                alias: payload.alias,
                replace: payload.replace,
                expected_revision: payload.expected_revision,
                lifecycle: payload
                    .lifecycle
                    .unwrap_or(nession_protocol::contracts::session::v1::MountLifecycle::Durable),
                created_via: payload.created_via.or_else(|| Some("mcp".to_string())),
                server_url: String::new(),
                auth_token: String::new(),
            })
            .await)
    }

    async fn agent_image_unmount(
        &self,
        payload: nession_protocol::contracts::image::v1::ClientAgentImageUnmountPayload,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageUnmountResponse, ToolError> {
        self.ensure_target(&payload.agent_id)?;
        let Some(image_mounts) = self.tmux.image_mounts() else {
            return Err(ToolError::unavailable(
                "Agent Image Mount manager is unavailable",
            ));
        };
        Ok(image_mounts
            .unmount_agent_binding(
                &payload.binding_id,
                payload.request_id.as_deref(),
                payload.expected_revision,
            )
            .await)
    }

    async fn agent_image_mounts(
        &self,
        agent_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageMountsResponse, ToolError> {
        self.ensure_target(agent_id)?;
        let Some(image_mounts) = self.tmux.image_mounts() else {
            return Err(ToolError::unavailable(
                "Agent Image Mount manager is unavailable",
            ));
        };
        Ok(image_mounts.observe_agent_mounts())
    }

    async fn agent_image_operation(
        &self,
        agent_id: &str,
        operation_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageOperationResponse, ToolError>
    {
        self.ensure_target(agent_id)?;
        let Some(image_mounts) = self.tmux.image_mounts() else {
            return Err(ToolError::unavailable(
                "Agent Image Mount manager is unavailable",
            ));
        };
        Ok(image_mounts.get_operation(operation_id))
    }

    async fn session_image_mount(
        &self,
        agent_id: &str,
        payload: nession_protocol::contracts::session::v1::ClientSessionImageMountPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageMountResponse, ToolError>
    {
        self.ensure_target(agent_id)?;
        let session_name = payload
            .session_id
            .strip_prefix(&format!("{agent_id}:"))
            .unwrap_or(&payload.session_id)
            .to_string();
        let current_instance = self
            .tmux
            .session_instance_id(&session_name)
            .await
            .map_err(|e| ToolError::backend(format!("session not found: {e:#}")))?;
        if current_instance != payload.expected_instance_id {
            return Ok(
                nession_protocol::contracts::session::v1::SessionImageMountResponse {
                    success: false,
                    mount: None,
                    pending: None,
                    operation_id: None,
                    error: Some(format!(
                        "stale session instance: expected '{}', current '{}'",
                        payload.expected_instance_id, current_instance
                    )),
                    error_kind: Some(
                        nession_protocol::contracts::session::v1::SessionImageMountErrorKind::StaleInstance,
                    ),
                },
            );
        }
        let Some(image_mounts) = self.tmux.image_mounts() else {
            return Err(ToolError::unavailable(
                "Agent Image Mount manager is unavailable",
            ));
        };
        let mut reply = image_mounts
            .mount_session_binding(crate::session_image_mounts::SessionMountOptions {
                session_name: session_name.clone(),
                session_instance_id: current_instance.clone(),
                request_id: payload.request_id,
                image_digest: payload.image_digest,
                image_ref: payload.image_ref,
                resolved_manifest_digest: None,
                grant: None,
                alias: payload.alias,
                replace: payload.replace,
                expected_revision: payload.expected_revision,
                lifecycle: payload
                    .lifecycle
                    .unwrap_or(nession_protocol::contracts::session::v1::MountLifecycle::Durable),
                activate_env: payload.activate_env,
                created_via: payload.created_via.or_else(|| Some("mcp".to_string())),
                server_url: String::new(),
                auth_token: String::new(),
            })
            .await;
        if reply.success && payload.activate_env {
            let active_bins = image_mounts.active_session_env_bin_paths(&current_instance);
            if !active_bins.is_empty() {
                if let Ok(env_res) = self
                    .tmux
                    .env()
                    .sync_session_mount_path(&session_name, &active_bins)
                    .await
                {
                    if let Some(ref mut m) = reply.mount {
                        m.env_activation = Some(env_res);
                    }
                }
            }
        }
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
        let current_instance = self
            .tmux
            .session_instance_id(&session_name)
            .await
            .map_err(|e| ToolError::backend(format!("session not found: {e:#}")))?;
        if current_instance != payload.expected_instance_id {
            return Ok(
                nession_protocol::contracts::session::v1::SessionImageUnmountResponse {
                    success: false,
                    mount_id: payload.mount_id,
                    released: false,
                    physical_unmounted: None,
                    remaining_consumers: None,
                    error: Some(format!(
                        "stale session instance: expected '{}', current '{}'",
                        payload.expected_instance_id, current_instance
                    )),
                    error_kind: Some(
                        nession_protocol::contracts::session::v1::SessionImageMountErrorKind::StaleInstance,
                    ),
                },
            );
        }
        let Some(image_mounts) = self.tmux.image_mounts() else {
            return Err(ToolError::unavailable(
                "Agent Image Mount manager is unavailable",
            ));
        };
        let had_env_bins = !image_mounts
            .active_session_env_bin_paths(&current_instance)
            .is_empty();
        let reply = image_mounts
            .unmount_session_binding(
                &current_instance,
                &payload.mount_id,
                payload.request_id.as_deref(),
                payload.expected_revision,
            )
            .await;
        if reply.success && had_env_bins {
            let remaining_bins = image_mounts.active_session_env_bin_paths(&current_instance);
            let _ = self
                .tmux
                .env()
                .sync_session_mount_path(&session_name, &remaining_bins)
                .await;
        }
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
        let current_instance = self
            .tmux
            .session_instance_id(&session_name)
            .await
            .map_err(|e| ToolError::backend(format!("session not found: {e:#}")))?;
        if let Some(ref expected) = payload.expected_instance_id {
            if &current_instance != expected {
                return Ok(
                    nession_protocol::contracts::session::v1::SessionImageMountsResponse {
                        success: false,
                        session_instance_id: Some(current_instance.clone()),
                        observed_at: chrono::Utc::now().timestamp(),
                        completeness: nession_protocol::contracts::session::v1::SessionImageObservationCompleteness::Unavailable,
                        uses: Vec::new(),
                        error: Some(format!(
                            "stale session instance: expected '{expected}', current '{current_instance}'"
                        )),
                        error_kind: Some(
                            nession_protocol::contracts::session::v1::SessionImageMountErrorKind::StaleInstance,
                        ),
                    },
                );
            }
        }
        let Some(image_mounts) = self.tmux.image_mounts() else {
            return Err(ToolError::unavailable(
                "Agent Image Mount manager is unavailable",
            ));
        };
        Ok(image_mounts.observe_session_mounts(
            &session_name,
            &current_instance,
            self.tmux.sandbox_runtime().map(std::convert::AsRef::as_ref),
        ))
    }

    async fn list_sessions(&self, agent_id: &str) -> Result<SessionListOutput, ToolError> {
        self.ensure_target(agent_id)?;
        let mut sessions = self
            .tmux
            .list_sessions()
            .await
            .map_err(|error| ToolError::backend(format!("{error:#}")))?;
        attach_session_summaries(&self.session_metadata, &mut sessions).await;
        let reply = SessionListResponse {
            sessions,
            stale_agents: Vec::new(),
        };
        Ok(SessionListOutput::from_agent_sessions(
            agent_id,
            &reply.sessions,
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
        let working_dir = match working_dir {
            Some(path) => SessionManager::validate_initial_working_dir(path)
                .map_err(|error| ToolError::invalid_argument(error.to_string()))?,
            None => self.default_working_dir.clone(),
        };
        // The Tool validates too; this is the owner's own refusal before the
        // create runs, through the same shared contract.
        let normalized = initial_metadata
            .map(SessionInitialMetadata::normalized)
            .transpose()
            .map_err(|error| ToolError::invalid_argument(error.to_string()))?;
        // The MCP seam may be reached in-process by a host that bypassed the
        // Tool's own validation; the Agent owner re-validates (#4729).
        let parent = crate::session::parent::validate_declared_parent(parent, &self.agent_id, name)
            .map_err(ToolError::invalid_argument)?;
        let tmux = Arc::clone(&self.tmux);
        let store = Arc::clone(&self.session_metadata);
        let terminal_cols = self.terminal_cols;
        let session_name = name.to_string();
        let queued_name = session_name.clone();
        let agent_id = self.agent_id.clone();
        let session_created = self.session_created.clone();
        let response = self
            .run_keyed(&session_name, async move {
                let initial = normalized.as_ref().map(|metadata| InitialSessionMetadata {
                    store: store.as_ref(),
                    metadata,
                });
                let outcome = tmux
                    .create_session_with_options(
                        &queued_name,
                        terminal_cols,
                        24,
                        &working_dir,
                        Some(SessionBindingInput {
                            revision: 0,
                            profiles: &[],
                            snapshots: &[],
                        }),
                        None,
                        initial.as_ref(),
                        parent.as_ref(),
                    )
                    .await
                    .map_err(|error| ToolError::backend(format!("{error:#}")))?;
                let mut warnings = outcome.warnings;
                // #4073: the Session and its environment binding now exist, so
                // the composed capability hook can resolve the authoritative
                // directory and prepare its own state. Failure is a warning;
                // the capability's enter-time check remains fail-closed.
                if let Some(hook) = &session_created {
                    if let Some(warning) = hook.session_created(&agent_id, &queued_name).await {
                        warnings.push(warning);
                    }
                }
                Ok(SessionCreatedOutput {
                    name: queued_name,
                    warnings,
                    instance_id: outcome.instance_id,
                    metadata: outcome.metadata,
                    parent: outcome.parent,
                })
            })
            .await?;
        Ok(response)
    }

    async fn kill_session(
        &self,
        agent_id: &str,
        name: &str,
        expected_instance_id: &str,
    ) -> Result<SessionKillResponse, ToolError> {
        self.ensure_target(agent_id)?;
        let tmux = Arc::clone(&self.tmux);
        let sessions = Arc::clone(&self.sessions);
        let session_name = name.to_string();
        let queued_name = session_name.clone();
        let expected = expected_instance_id.to_string();
        let response = self
            .run_keyed(&session_name, async move {
                // #4302: the identity check and the termination run in this
                // one keyed-lane work item — the same lane a same-name create
                // is serialized on — so a replacement cannot interleave
                // between them. A stale caller is a classified refusal and
                // the successor's Session, binding and attachment are untouched.
                tmux.kill_session_guarded(&queued_name, Some(&expected))
                    .await
                    .map_err(|error| {
                        let (kind, detail) = error_kind_and_detail(&error);
                        ToolError::new(ToolErrorKind::from_wire(kind), detail)
                    })?;
                // The tmux Session is gone; an attachment left behind would
                // answer the next attach with a dead backend. Same retirement
                // the P2P route runs.
                sessions
                    .retire_session(
                        &queued_name,
                        "the session was killed; create or attach a new one",
                    )
                    .await;
                Ok(SessionKillResponse { name: queued_name })
            })
            .await?;
        Ok(response)
    }

    async fn capture_session(
        &self,
        agent_id: &str,
        request: SessionCapturePayload,
    ) -> Result<SessionCaptureResponse, ToolError> {
        self.ensure_target(agent_id)?;
        // Read-only: no keyed lane, no attachment, no ControlLease.
        crate::session::capture::capture(&self.tmux, &request)
            .await
            .map_err(|error| {
                let (kind, detail) = error_kind_and_detail(&error);
                ToolError::new(ToolErrorKind::from_wire(kind), detail)
            })
    }

    async fn input_session(
        &self,
        agent_id: &str,
        request: SessionInputPayload,
    ) -> Result<SessionInputResponse, ToolError> {
        self.ensure_target(agent_id)?;
        let tmux = Arc::clone(&self.tmux);
        let sessions = Arc::clone(&self.sessions);
        let service = Arc::clone(&self.service);
        let session_name = request.name.clone();
        self.run_keyed(&session_name, async move {
            // The batch is validated, fenced and written inside the same
            // keyed lane as every other mutation of this Session (#4860).
            crate::session::scoped_input::send_input(&tmux, &service, &sessions, &request)
                .await
                .map_err(|error| {
                    let (kind, detail) = error_kind_and_detail(&error);
                    ToolError::new(ToolErrorKind::from_wire(kind), detail)
                })
        })
        .await
    }

    async fn get_session_metadata(
        &self,
        agent_id: &str,
        name: &str,
    ) -> Result<SessionMetadataResponse, ToolError> {
        self.ensure_target(agent_id)?;
        Ok(metadata_reply(
            self.session_metadata.read_current(name).await,
        ))
    }

    async fn update_session_metadata(
        &self,
        agent_id: &str,
        request: SessionMetadataPatchPayload,
    ) -> Result<SessionMetadataResponse, ToolError> {
        self.ensure_target(agent_id)?;
        Ok(metadata_reply(
            self.session_metadata
                .patch(
                    &request.name,
                    &request.expected_instance_id,
                    request.expected_revision,
                    &request.patch,
                )
                .await,
        ))
    }

    async fn call_extension_tool(
        &self,
        agent_id: &str,
        tool: &str,
        arguments: serde_json::Map<String, serde_json::Value>,
    ) -> Result<serde_json::Value, ToolError> {
        self.call_extension_tool_reply(agent_id, tool, arguments)
            .await
            .map(|reply| reply.structured)
    }

    async fn call_extension_tool_reply(
        &self,
        agent_id: &str,
        tool: &str,
        arguments: serde_json::Map<String, serde_json::Value>,
    ) -> Result<nession_mcp::tool::ToolReply, ToolError> {
        if agent_id == self.agent_id {
            return Err(ToolError::invalid_argument(
                "the local Agent's own contributed Tool executes through its owning handler; \
                 this routed entry never re-enters it",
            ));
        }
        match &self.remote {
            Some(remote) => {
                remote
                    .call_extension_tool_reply(agent_id, tool, arguments)
                    .await
            }
            None => Err(ToolError::unavailable(format!(
                "this standalone Agent has no Server route to Agent '{agent_id}'"
            ))),
        }
    }
}

/// Turn the owner's result into the shared typed answer.
///
/// A store refusal is the owner's answer, not an MCP transport failure: the
/// Tool maps its stable kind and returns no success shape.
fn metadata_reply(result: anyhow::Result<SessionMetadataSnapshot>) -> SessionMetadataResponse {
    match result {
        Ok(snapshot) => {
            SessionMetadataResponse::success_for(snapshot.instance_id, snapshot.metadata)
        }
        Err(error) => {
            let (kind, detail) = error_kind_and_detail(&error);
            SessionMetadataResponse {
                success: false,
                error: Some(detail),
                error_kind: Some(kind.to_string()),
                metadata: None,
                instance_id: None,
            }
        }
    }
}

// A real shared-key queue must not run abandoned MCP work after the earlier
// owner operation releases the key. This uses explicit barriers, not sleeps.
#[cfg(test)]
mod mcp_cancellation_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[tokio::test]
    async fn abandoned_queued_mutation_never_starts_after_lane_release() {
        let mut lane = KeyedLane::<ResourceKey>::new(16, "mcp test ");
        let key = ResourceKey::Session("held-session".to_string());
        let (started_sender, started_receiver) = tokio::sync::oneshot::channel();
        let (release_sender, release_receiver) = tokio::sync::oneshot::channel();
        lane.enqueue(
            key.clone(),
            Box::pin(async move {
                let _ = started_sender.send(());
                let _ = release_receiver.await;
            }),
        )
        .await;
        started_receiver
            .await
            .expect("the first mutation claimed this key");

        let (request, admission) = PendingMutation::new();
        let executed = Arc::new(AtomicBool::new(false));
        let observed = Arc::clone(&executed);
        lane.enqueue(
            key,
            Box::pin(async move {
                if admission.try_begin() {
                    observed.store(true, Ordering::SeqCst);
                }
            }),
        )
        .await;
        drop(request); // exactly what an outer MCP timeout does to run_keyed
        release_sender.send(()).expect("release blocker");
        lane.drain().await;
        assert!(!executed.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn started_mutation_finishes_even_after_caller_abandons_reply() {
        let mut lane = KeyedLane::<ResourceKey>::new(16, "mcp test ");
        let key = ResourceKey::Session("running-session".to_string());
        let (request, admission) = PendingMutation::new();
        let executed = Arc::new(AtomicBool::new(false));
        let observed = Arc::clone(&executed);
        let (started_sender, started_receiver) = tokio::sync::oneshot::channel();
        let (release_sender, release_receiver) = tokio::sync::oneshot::channel();
        lane.enqueue(
            key,
            Box::pin(async move {
                if admission.try_begin() {
                    let _ = started_sender.send(());
                    let _ = release_receiver.await;
                    observed.store(true, Ordering::SeqCst);
                }
            }),
        )
        .await;
        started_receiver.await.expect("worker entered its mutation");
        drop(request); // the owner must finish a mutation already admitted
        release_sender.send(()).expect("release running work");
        lane.drain().await;
        assert!(executed.load(Ordering::SeqCst));
    }
}

#[cfg(test)]
mod routing_tests {
    use super::*;

    fn backend() -> AgentNodeBackend {
        let tmux = Arc::new(SessionManager::new());
        AgentNodeBackend {
            agent_id: "agent-a".to_string(),
            tmux: Arc::clone(&tmux),
            sessions: Arc::new(SessionRegistry::new()),
            service: Arc::new(crate::session::service::SessionService::new(
                Arc::clone(&tmux),
                crate::config::AttachMode::Plain,
            )),
            default_working_dir: "/tmp".to_string(),
            terminal_cols: 80,
            mutations: crate::execution::mutation_scheduler(),
            session_metadata: Arc::new(SessionMetadataStore::new(tmux)),
            session_created: None,
            remote: None,
        }
    }

    #[tokio::test]
    async fn the_local_agent_is_never_reentered_and_a_standalone_has_no_remote_route() {
        let local = backend()
            .call_extension_tool("agent-a", "fixture", serde_json::Map::new())
            .await
            .expect_err("the local Agent executes through its owning handler");
        assert_eq!(local.kind, ToolErrorKind::InvalidArgument);

        let remote = backend()
            .call_extension_tool("agent-b", "fixture", serde_json::Map::new())
            .await
            .expect_err("a standalone Agent has no Server route");
        assert_eq!(remote.kind, ToolErrorKind::Unavailable);
    }
}
