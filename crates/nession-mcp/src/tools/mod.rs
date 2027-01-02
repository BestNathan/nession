//! MCP baseline Session Tools plus Server-owned ENV file and Session
//! Environment Binding management.
//!
//! This module only declares the Tool modules and registers their handlers
//! with one [`ToolRegistry`]. It deliberately contains **no** `match name`
//! dispatch: a Tool's identity, schema, validation and execution live in its
//! own `<mcp_tool_name>.rs` file.

mod env_target;
mod memory_schema;
pub mod nession_agent_create_session;
pub mod nession_agent_get_session_metadata;
pub mod nession_agent_kill_session;
pub mod nession_agent_list_sessions;
pub mod nession_agent_mount;
pub mod nession_agent_mounts;
pub mod nession_agent_session_capture;
pub mod nession_agent_session_input;
pub mod nession_agent_unmount;
pub mod nession_agent_update_session_metadata;
pub mod nession_memory_curate;
pub mod nession_memory_retract;
pub mod nession_memory_retrieve;
pub mod nession_memory_search;
pub mod nession_memory_status;
pub mod nession_server_env_delete;
pub mod nession_server_env_get;
pub mod nession_server_env_list;
pub mod nession_server_env_write;
pub mod nession_server_image_list;
pub mod nession_server_image_pull;
pub mod nession_server_image_pull_policy_get;
pub mod nession_server_list_agents;
pub mod nession_server_project_create;
pub mod nession_server_project_get;
pub mod nession_server_project_list;
pub mod nession_server_project_location_observe;
pub mod nession_server_project_location_upsert;
pub mod nession_server_project_session_create;
pub mod nession_server_project_session_list;
pub mod nession_server_project_update;
pub mod nession_server_session_env_binding_get;
pub mod nession_server_session_env_binding_reapply;
pub mod nession_server_session_env_binding_set;
pub mod nession_server_timer_assignments;
pub mod nession_server_timer_cancel_run;
pub mod nession_server_timer_create;
pub mod nession_server_timer_get;
pub mod nession_server_timer_keep_session;
pub mod nession_server_timer_list;
pub mod nession_server_timer_pause;
pub mod nession_server_timer_resume;
pub mod nession_server_timer_run_log;
pub mod nession_server_timer_run_timeline;
pub mod nession_server_timer_runs;
pub mod nession_server_timer_trigger;
pub mod nession_server_timer_update;
pub mod nession_server_work_binding_create;
pub mod nession_server_work_binding_delete;
pub mod nession_server_work_binding_list;
pub mod nession_server_work_binding_update;
pub mod nession_server_work_create;
pub mod nession_server_work_get;
pub mod nession_server_work_list;
pub mod nession_server_work_update;
pub mod nession_server_worker_create;
pub mod nession_server_worker_get;
pub mod nession_server_worker_list;
pub mod nession_server_worker_run;
pub mod nession_server_worker_update;
pub mod nession_session_create;
mod project_schema;
mod work_schema;
mod worker_timer_schema;

use std::sync::Arc;

use crate::registry::{RegistryError, ToolRegistry};
use crate::tool::ToolHandler;

/// The baseline Tools every host advertises.
///
/// The order is the advertised order and is stable: Server-owned discovery
/// first, then the Agent-owned Session operations. A host composes Extension
/// contributions on top of this list through [`crate::catalog::McpCatalog`];
/// this function never sees a provider.
pub fn baseline_handlers() -> Vec<Arc<dyn ToolHandler>> {
    vec![
        Arc::new(nession_server_list_agents::NessionServerListAgents) as Arc<dyn ToolHandler>,
        Arc::new(nession_server_project_list::NessionServerProjectList),
        Arc::new(nession_server_project_get::NessionServerProjectGet),
        Arc::new(nession_server_project_create::NessionServerProjectCreate),
        Arc::new(nession_server_project_update::NessionServerProjectUpdate),
        Arc::new(nession_server_project_location_upsert::NessionServerProjectLocationUpsert),
        Arc::new(nession_server_project_location_observe::NessionServerProjectLocationObserve),
        Arc::new(nession_server_project_session_list::NessionServerProjectSessionList),
        Arc::new(nession_session_create::NessionSessionCreate),
        Arc::new(nession_server_project_session_create::NessionServerProjectSessionCreate),
        Arc::new(nession_server_env_list::NessionServerEnvList),
        Arc::new(nession_server_env_get::NessionServerEnvGet),
        Arc::new(nession_server_env_write::NessionServerEnvWrite),
        Arc::new(nession_server_env_delete::NessionServerEnvDelete),
        Arc::new(nession_server_session_env_binding_get::NessionServerSessionEnvBindingGet),
        Arc::new(nession_server_session_env_binding_set::NessionServerSessionEnvBindingSet),
        Arc::new(nession_server_session_env_binding_reapply::NessionServerSessionEnvBindingReapply),
        Arc::new(nession_server_image_list::NessionServerImageList),
        Arc::new(nession_server_image_pull::NessionServerImagePull),
        Arc::new(nession_server_image_pull_policy_get::NessionServerImagePullPolicyGet),
        Arc::new(nession_server_work_list::NessionServerWorkList),
        Arc::new(nession_server_work_get::NessionServerWorkGet),
        Arc::new(nession_server_work_create::NessionServerWorkCreate),
        Arc::new(nession_server_work_update::NessionServerWorkUpdate),
        Arc::new(nession_server_work_binding_list::NessionServerWorkBindingList),
        Arc::new(nession_server_work_binding_create::NessionServerWorkBindingCreate),
        Arc::new(nession_server_work_binding_update::NessionServerWorkBindingUpdate),
        Arc::new(nession_server_work_binding_delete::NessionServerWorkBindingDelete),
        Arc::new(nession_server_worker_list::NessionServerWorkerList),
        Arc::new(nession_server_worker_get::NessionServerWorkerGet),
        Arc::new(nession_server_worker_create::NessionServerWorkerCreate),
        Arc::new(nession_server_worker_update::NessionServerWorkerUpdate),
        Arc::new(nession_server_worker_run::NessionServerWorkerRun),
        Arc::new(nession_server_timer_list::NessionServerTimerList),
        Arc::new(nession_server_timer_get::NessionServerTimerGet),
        Arc::new(nession_server_timer_create::NessionServerTimerCreate),
        Arc::new(nession_server_timer_update::NessionServerTimerUpdate),
        Arc::new(nession_server_timer_pause::NessionServerTimerPause),
        Arc::new(nession_server_timer_resume::NessionServerTimerResume),
        Arc::new(nession_server_timer_trigger::NessionServerTimerTrigger),
        Arc::new(nession_server_timer_assignments::NessionServerTimerAssignments),
        Arc::new(nession_server_timer_runs::NessionServerTimerRuns),
        Arc::new(nession_server_timer_run_timeline::NessionServerTimerRunTimeline),
        Arc::new(nession_server_timer_run_log::NessionServerTimerRunLog),
        Arc::new(nession_server_timer_keep_session::NessionServerTimerKeepSession),
        Arc::new(nession_server_timer_cancel_run::NessionServerTimerCancelRun),
        Arc::new(nession_memory_status::NessionMemoryStatus),
        Arc::new(nession_memory_search::NessionMemorySearch),
        Arc::new(nession_memory_retrieve::NessionMemoryRetrieve),
        Arc::new(nession_memory_curate::NessionMemoryCurate),
        Arc::new(nession_memory_retract::NessionMemoryRetract),
        Arc::new(nession_agent_list_sessions::NessionAgentListSessions),
        Arc::new(nession_agent_kill_session::NessionAgentKillSession),
        Arc::new(nession_agent_session_capture::NessionAgentSessionCapture),
        Arc::new(nession_agent_session_input::NessionAgentSessionInput),
        Arc::new(nession_agent_get_session_metadata::NessionAgentGetSessionMetadata),
        Arc::new(nession_agent_update_session_metadata::NessionAgentUpdateSessionMetadata),
        Arc::new(nession_agent_mount::NessionAgentMount),
        Arc::new(nession_agent_mounts::NessionAgentMounts),
        Arc::new(nession_agent_unmount::NessionAgentUnmount),
    ]
}

/// Build the baseline-only catalog.
///
/// Hosts that compose Extension contributions build a
/// [`crate::catalog::McpCatalog`] instead; both paths register the same
/// baseline Tools in the same order.
pub fn registry() -> Result<ToolRegistry, RegistryError> {
    ToolRegistry::build(baseline_handlers())
}

/// The exact names this service advertises.
pub const TOOL_NAMES: &[&str] = &[
    "nession_server_list_agents",
    "nession_server_project_list",
    "nession_server_project_get",
    "nession_server_project_create",
    "nession_server_project_update",
    "nession_server_project_location_upsert",
    "nession_server_project_location_observe",
    "nession_server_project_session_list",
    "nession_session_create",
    "nession_server_project_session_create",
    "nession_server_env_list",
    "nession_server_env_get",
    "nession_server_env_write",
    "nession_server_env_delete",
    "nession_server_session_env_binding_get",
    "nession_server_session_env_binding_set",
    "nession_server_session_env_binding_reapply",
    "nession_server_image_list",
    "nession_server_image_pull",
    "nession_server_image_pull_policy_get",
    "nession_server_work_list",
    "nession_server_work_get",
    "nession_server_work_create",
    "nession_server_work_update",
    "nession_server_work_binding_list",
    "nession_server_work_binding_create",
    "nession_server_work_binding_update",
    "nession_server_work_binding_delete",
    "nession_server_worker_list",
    "nession_server_worker_get",
    "nession_server_worker_create",
    "nession_server_worker_update",
    "nession_server_worker_run",
    "nession_server_timer_list",
    "nession_server_timer_get",
    "nession_server_timer_create",
    "nession_server_timer_update",
    "nession_server_timer_pause",
    "nession_server_timer_resume",
    "nession_server_timer_trigger",
    "nession_server_timer_assignments",
    "nession_server_timer_runs",
    "nession_server_timer_run_timeline",
    "nession_server_timer_run_log",
    "nession_server_timer_keep_session",
    "nession_server_timer_cancel_run",
    "nession_memory_status",
    "nession_memory_search",
    "nession_memory_retrieve",
    "nession_memory_curate",
    "nession_memory_retract",
    "nession_agent_list_sessions",
    "nession_agent_kill_session",
    "nession_agent_session_capture",
    "nession_agent_session_input",
    "nession_agent_get_session_metadata",
    "nession_agent_update_session_metadata",
    "nession_agent_mount",
    "nession_agent_mounts",
    "nession_agent_unmount",
];

#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use nession_protocol::contracts::agent::v1::WebAgentsListResponse;
    use nession_protocol::contracts::project::v1::{
        ProjectGetPayload, ProjectGetResponsePayload, ProjectListResponsePayload,
    };
    use serde_json::{json, Value};

    use crate::backend::{ClusterBackend, NodeBackend};
    use crate::error::ToolError;
    use crate::tool::ToolContext;
    use crate::tools::nession_agent_create_session::SessionCreatedOutput;
    use crate::tools::nession_agent_list_sessions::SessionListOutput;
    use nession_protocol::contracts::env::v1::{
        ClientEnvDeletePayload, ClientEnvDeleteResponsePayload, ClientEnvGetPayload,
        ClientEnvGetResponsePayload, ClientEnvListResponsePayload, ClientEnvWritePayload,
        ClientEnvWriteResponsePayload, EnvFileRef, EnvSource,
    };
    use nession_protocol::contracts::session::v1::{
        ClientSessionCreatePayload, ClientSessionCreateResponsePayload,
        ClientSessionEnvBindingGetPayload, ClientSessionEnvBindingReapplyPayload,
        ClientSessionEnvBindingResponsePayload, ClientSessionEnvBindingSetPayload,
        SessionCaptureMode, SessionCapturePayload, SessionCaptureResponse, SessionInitialMetadata,
        SessionInputAction, SessionInputPayload, SessionInputResponse, SessionKillResponse,
        SessionMetadataPatchPayload, SessionMetadataResponse, SessionRef, WebSessionsListResponse,
    };

    /// What one Tool call asked the backend for.
    #[derive(Debug, Clone, PartialEq)]
    pub enum Recorded {
        ListAgents,
        ListServerSessions(Option<String>, bool),
        ProjectList,
        ProjectGet(String),
        ProjectCreate(Value),
        ProjectUpdate(Value),
        ProjectLocationCreate(Value),
        ProjectLocationUpdate(Value),
        ProjectLocationObserve(Value),
        CreateProjectSession(Value),
        EnvList,
        EnvGet(String, EnvSource, Option<String>),
        EnvWrite(String, EnvSource, Option<String>, String, bool, bool),
        EnvDelete(String, EnvSource, Option<String>, bool),
        BindingGet(String),
        BindingSet(String, u64, Vec<EnvFileRef>),
        BindingReapply(String, u64),
        ImagePullPolicyGet,
        WorkList(
            Option<nession_protocol::contracts::work::v1::NativeWorkStatus>,
            Option<String>,
        ),
        WorkGet(String),
        WorkCreate(Value),
        WorkUpdate(Value),
        WorkBindingList,
        WorkBindingCreate(Value),
        WorkBindingUpdate(Value),
        WorkBindingDelete(String),
        MemoryStatus(Option<String>, Option<String>),
        MemorySearch(Option<String>, String),
        MemoryRetrieve(Option<String>, bool),
        MemoryStage(String, String),
        MemoryPromote(String, String),
        MemoryResolve(String, String),
        MemoryRetract(String, String),
        ListSessions(String),
        KillSession(String, String, String),
        CaptureSession(String, String, String, SessionCaptureMode, u32),
        InputSession(String, String, String, Vec<SessionInputAction>, bool),
        GetSessionMetadata(String, String),
        UpdateSessionMetadata(String, SessionMetadataPatchPayload),
    }

    /// A backend pair that records calls and answers a canned reply.
    pub struct Recording {
        pub calls: Mutex<Vec<Recorded>>,
        /// `agent.session.list`-style reply for the Node seam.
        pub node_sessions: Mutex<Value>,
        /// `server.session.list`-style reply for the Cluster seam.
        pub server_sessions: Mutex<Value>,
        pub project_list_reply: Mutex<Value>,
        pub project_get_reply: Mutex<Value>,
        /// Optional explicit create reply; `None` echoes the request's
        /// `project_id` as a confirmed association.
        pub create_project_session_reply: Mutex<Option<Value>>,
        /// Canned reply for the Agent metadata get/update seams.
        pub metadata_reply: Mutex<Value>,
        /// Optional explicit capture reply; `None` answers a small text capture.
        pub capture_reply: Mutex<Option<Value>>,
        /// Canned input receipt.
        pub input_reply: Mutex<Value>,
    }

    impl Default for Recording {
        fn default() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                node_sessions: Mutex::new(json!({ "sessions": [], "stale_agents": [] })),
                server_sessions: Mutex::new(json!({ "sessions": [], "stale_agents": [] })),
                project_list_reply: Mutex::new(json!({ "projects": [] })),
                project_get_reply: Mutex::new(json!({
                    "success": true,
                    "project": project_fixture("project-123e4567-e89b-42d3-a456-426614174000")
                })),
                create_project_session_reply: Mutex::new(None),
                metadata_reply: Mutex::new(json!({
                    "success": true,
                    "metadata": { "revision": 0, "tags": [] },
                    "instance_id": "instance-a"
                })),
                capture_reply: Mutex::new(None),
                input_reply: Mutex::new(json!({
                    "name": "dev",
                    "instance_id": "instance-a",
                    "operation_id": "operation-fixture",
                    "delivery": "applied",
                    "applied_actions": 1,
                    "applied_bytes": 1,
                    "control_generation": 1
                })),
            }
        }
    }

    /// One canonical Project JSON fixture.
    pub fn project_fixture(project_id: &str) -> Value {
        json!({
            "project_id": project_id,
            "revision": 1,
            "name": "Fixture Project",
            "description": "a test declaration",
            "source": { "repository_url": "https://example.com/repo.git", "ref": "main" },
            "locations": [{
                "location_id": "loc-00000000-0000-4000-8000-000000000001",
                "project_id": project_id,
                "name": "project",
                "is_default": true,
                "kind": {
                    "type": "existing",
                    "agent_id": "agent-1",
                    "path": "/srv/project"
                },
                "checkout_policy": {
                    "default_mode": "direct",
                    "root_protection": "none",
                    "fetch_before_worktree": false
                },
                "created_at": 1,
                "updated_at": 2
            }],
            "session_defaults": {
                "shell": "bash",
                "env_profile_ids": ["base.env"],
                "sandbox_policy_ref": "default"
            },
            "image_digest": null,
            "created_at": 1,
            "updated_at": 2
        })
    }

    impl Recording {
        pub fn calls(&self) -> Vec<Recorded> {
            self.calls.lock().expect("recording lock").clone()
        }

        pub fn set_node_sessions(&self, sessions: &[Value]) {
            *self.node_sessions.lock().expect("node sessions") =
                json!({ "sessions": sessions, "stale_agents": [] });
        }

        pub fn set_server_sessions(&self, sessions: &[Value]) {
            *self.server_sessions.lock().expect("server sessions") =
                json!({ "sessions": sessions, "stale_agents": [] });
        }

        pub fn set_project_list_reply(&self, reply: Value) {
            *self.project_list_reply.lock().expect("project list") = reply;
        }

        pub fn set_project_get_reply(&self, reply: Value) {
            *self.project_get_reply.lock().expect("project get") = reply;
        }

        pub fn set_create_project_session_reply(&self, reply: Value) {
            *self
                .create_project_session_reply
                .lock()
                .expect("create project session") = Some(reply);
        }

        pub fn set_metadata_reply(&self, reply: Value) {
            *self.metadata_reply.lock().expect("metadata reply") = reply;
        }

        pub fn set_capture_reply(&self, reply: Value) {
            *self.capture_reply.lock().expect("capture reply") = Some(reply);
        }

        pub fn set_input_reply(&self, reply: Value) {
            *self.input_reply.lock().expect("input reply") = reply;
        }

        fn metadata_reply(&self) -> Result<SessionMetadataResponse, ToolError> {
            let reply = self.metadata_reply.lock().expect("metadata reply").clone();
            serde_json::from_value(reply).map_err(|error| ToolError::backend(error.to_string()))
        }
    }

    #[async_trait]
    impl ClusterBackend for Recording {
        async fn list_agents(&self) -> Result<WebAgentsListResponse, ToolError> {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::ListAgents);
            serde_json::from_value(json!({ "agents": [] }))
                .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn list_sessions(
            &self,
            agent_id: Option<&str>,
            force: bool,
        ) -> Result<WebSessionsListResponse, ToolError> {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::ListServerSessions(
                    agent_id.map(str::to_owned),
                    force,
                ));
            let reply = self
                .server_sessions
                .lock()
                .expect("server sessions")
                .clone();
            serde_json::from_value(reply).map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn project_list(&self) -> Result<ProjectListResponsePayload, ToolError> {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::ProjectList);
            let reply = self
                .project_list_reply
                .lock()
                .expect("project list")
                .clone();
            serde_json::from_value(reply).map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn project_get(
            &self,
            payload: ProjectGetPayload,
        ) -> Result<ProjectGetResponsePayload, ToolError> {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::ProjectGet(payload.project_id));
            let reply = self.project_get_reply.lock().expect("project get").clone();
            serde_json::from_value(reply).map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn project_create(
            &self,
            payload: nession_protocol::contracts::project::v1::ProjectCreatePayload,
        ) -> Result<nession_protocol::contracts::project::v1::ProjectCreateResponsePayload, ToolError>
        {
            let value = serde_json::to_value(&payload)
                .map_err(|error| ToolError::backend(error.to_string()))?;
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::ProjectCreate(value));
            serde_json::from_value(json!({
                "success": true,
                "project": project_fixture("project-123e4567-e89b-42d3-a456-426614174000"),
                "warnings": [],
                "replayed": false
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn project_update(
            &self,
            payload: nession_protocol::contracts::project::v1::ProjectUpdatePayload,
        ) -> Result<nession_protocol::contracts::project::v1::ProjectUpdateResponsePayload, ToolError>
        {
            let project_id = payload.project_id.clone();
            let value = serde_json::to_value(&payload)
                .map_err(|error| ToolError::backend(error.to_string()))?;
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::ProjectUpdate(value));
            let mut project = project_fixture(&project_id);
            project["revision"] = json!(payload.expected_revision.unwrap_or(1) + 1);
            serde_json::from_value(json!({
                "success": true,
                "project": project,
                "warnings": []
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn project_location_create(
            &self,
            payload: nession_protocol::contracts::project::v1::ProjectLocationCreatePayload,
        ) -> Result<
            nession_protocol::contracts::project::v1::ProjectLocationCreateResponsePayload,
            ToolError,
        > {
            let value = serde_json::to_value(&payload)
                .map_err(|error| ToolError::backend(error.to_string()))?;
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::ProjectLocationCreate(value));
            serde_json::from_value(json!({
                "success": true,
                "revision": payload.expected_revision.unwrap_or(1) + 1,
                "location": {
                    "location_id": "loc-00000000-0000-4000-8000-000000000002",
                    "project_id": payload.project_id,
                    "name": payload.name.unwrap_or_else(|| "loc".to_string()),
                    "is_default": payload.is_default,
                    "kind": payload.kind,
                    "checkout_policy": payload.checkout_policy,
                    "created_at": 1,
                    "updated_at": 2
                },
                "warnings": [],
                "replayed": false
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn project_location_update(
            &self,
            payload: nession_protocol::contracts::project::v1::ProjectLocationUpdatePayload,
        ) -> Result<
            nession_protocol::contracts::project::v1::ProjectLocationUpdateResponsePayload,
            ToolError,
        > {
            let value = serde_json::to_value(&payload)
                .map_err(|error| ToolError::backend(error.to_string()))?;
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::ProjectLocationUpdate(value));
            serde_json::from_value(json!({
                "success": true,
                "revision": payload.expected_revision.unwrap_or(1) + 1,
                "location": {
                    "location_id": payload.location_id,
                    "project_id": payload.project_id,
                    "name": payload.name.unwrap_or_else(|| "loc".to_string()),
                    "is_default": payload.is_default,
                    "kind": payload.kind,
                    "checkout_policy": payload.checkout_policy,
                    "created_at": 1,
                    "updated_at": 2
                },
                "warnings": []
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn project_location_observe(
            &self,
            payload: nession_protocol::contracts::project::v1::ProjectLocationObservePayload,
        ) -> Result<
            nession_protocol::contracts::project::v1::ProjectLocationObserveResponsePayload,
            ToolError,
        > {
            let location_id = payload.location_id.clone();
            let value = serde_json::to_value(&payload)
                .map_err(|error| ToolError::backend(error.to_string()))?;
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::ProjectLocationObserve(value));
            serde_json::from_value(json!({
                "success": true,
                "observation": {
                    "location_id": location_id,
                    "availability": "agent_offline",
                    "detail": "Agent offline",
                    "observed_at": 1
                }
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn create_project_session(
            &self,
            payload: ClientSessionCreatePayload,
        ) -> Result<ClientSessionCreateResponsePayload, ToolError> {
            let value = serde_json::to_value(&payload)
                .map_err(|error| ToolError::backend(error.to_string()))?;
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::CreateProjectSession(value));
            let explicit = self
                .create_project_session_reply
                .lock()
                .expect("create project session")
                .clone();
            let reply = explicit.unwrap_or_else(|| {
                json!({
                    "success": true,
                    "session_id": format!("{}:{}", payload.agent_id, payload.name),
                    "project_id": payload.project_id,
                    "instance_id": "instance-a",
                    "warnings": []
                })
            });
            serde_json::from_value(reply).map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn env_list(&self) -> Result<ClientEnvListResponsePayload, ToolError> {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::EnvList);
            serde_json::from_value(json!({ "files": [] }))
                .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn env_get(
            &self,
            payload: ClientEnvGetPayload,
        ) -> Result<ClientEnvGetResponsePayload, ToolError> {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::EnvGet(
                    payload.name,
                    payload.source,
                    payload.agent_id,
                ));
            serde_json::from_value(
                json!({ "success": true, "content": "PUBLIC=1\n", "in_use_by": [] }),
            )
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn env_write(
            &self,
            payload: ClientEnvWritePayload,
        ) -> Result<ClientEnvWriteResponsePayload, ToolError> {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::EnvWrite(
                    payload.name,
                    payload.source,
                    payload.agent_id,
                    payload.content,
                    payload.overwrite,
                    payload.force,
                ));
            serde_json::from_value(json!({ "success": true, "exists": false, "warnings": [] }))
                .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn env_delete(
            &self,
            payload: ClientEnvDeletePayload,
        ) -> Result<ClientEnvDeleteResponsePayload, ToolError> {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::EnvDelete(
                    payload.name,
                    payload.source,
                    payload.agent_id,
                    payload.force,
                ));
            serde_json::from_value(json!({ "success": true }))
                .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn session_env_binding_get(
            &self,
            payload: ClientSessionEnvBindingGetPayload,
        ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::BindingGet(payload.session_id));
            serde_json::from_value(json!({
                "success": true,
                "binding": {
                    "session_id": "agent-a:dev",
                    "desired_revision": 3,
                    "desired_profiles": [],
                    "observed": {
                        "applied_revision": 3,
                        "status": "in_sync",
                        "profiles": [],
                        "managed_keys": ["PUBLIC"]
                    }
                },
                "warnings": []
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn session_env_binding_set(
            &self,
            payload: ClientSessionEnvBindingSetPayload,
        ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
            let expected = payload.expected_revision.expect("the Tool requires one");
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::BindingSet(
                    payload.session_id,
                    expected,
                    payload.profiles,
                ));
            serde_json::from_value(json!({ "success": true, "binding": null, "warnings": [] }))
                .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn session_env_binding_reapply(
            &self,
            payload: ClientSessionEnvBindingReapplyPayload,
        ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
            let expected = payload.expected_revision.expect("the Tool requires one");
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::BindingReapply(payload.session_id, expected));
            serde_json::from_value(json!({ "success": true, "binding": null, "warnings": [] }))
                .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn image_pull_policy_get(
            &self,
        ) -> Result<
            nession_protocol::contracts::image::v1::ImagePullPolicyGetResponsePayload,
            ToolError,
        > {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::ImagePullPolicyGet);
            serde_json::from_value(json!({
                "success": true,
                "policy": {
                    "enabled": true,
                    "origins": ["ghcr.io/bestnathan/"],
                    "redirect_hosts": ["pkg-containers.githubusercontent.com"],
                    "proxy_configured": true,
                    "https_proxy_configured": true,
                    "no_proxy_configured": false
                }
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn work_list(
            &self,
            payload: nession_protocol::contracts::work::v1::WorkListPayload,
        ) -> Result<nession_protocol::contracts::work::v1::WorkListResponsePayload, ToolError>
        {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::WorkList(payload.status, payload.project_id));
            serde_json::from_value(json!({ "works": [] }))
                .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn work_get(
            &self,
            payload: nession_protocol::contracts::work::v1::WorkGetPayload,
        ) -> Result<nession_protocol::contracts::work::v1::WorkGetResponsePayload, ToolError>
        {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::WorkGet(payload.work_id.clone()));
            serde_json::from_value(json!({
                "success": true,
                "work": {
                    "work_id": payload.work_id,
                    "title": "Fixture Work",
                    "description": "Fixture description",
                    "status": "open",
                    "created_at": 1,
                    "updated_at": 2
                }
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn work_create(
            &self,
            payload: nession_protocol::contracts::work::v1::WorkCreatePayload,
        ) -> Result<nession_protocol::contracts::work::v1::WorkCreateResponsePayload, ToolError>
        {
            let value = serde_json::to_value(&payload)
                .map_err(|error| ToolError::backend(error.to_string()))?;
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::WorkCreate(value));
            serde_json::from_value(json!({
                "success": true,
                "work": {
                    "work_id": "work-11111111-1111-4111-8111-111111111111",
                    "title": payload.title,
                    "description": payload.description,
                    "status": payload.status.unwrap_or_default(),
                    "project_id": payload.project_id,
                    "location_id": payload.location_id,
                    "checkout_mode": payload.checkout_mode,
                    "created_at": 1,
                    "updated_at": 1
                }
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn work_update(
            &self,
            payload: nession_protocol::contracts::work::v1::WorkUpdatePayload,
        ) -> Result<nession_protocol::contracts::work::v1::WorkUpdateResponsePayload, ToolError>
        {
            let value = serde_json::to_value(&payload)
                .map_err(|error| ToolError::backend(error.to_string()))?;
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::WorkUpdate(value));
            serde_json::from_value(json!({
                "success": true,
                "work": {
                    "work_id": payload.work_id,
                    "title": payload.title,
                    "description": payload.description,
                    "status": payload.status,
                    "project_id": payload.project_id,
                    "location_id": payload.location_id,
                    "checkout_mode": payload.checkout_mode,
                    "created_at": 1,
                    "updated_at": 2
                }
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn work_binding_list(
            &self,
            _payload: nession_protocol::contracts::work::v1::WorkBindingListPayload,
        ) -> Result<nession_protocol::contracts::work::v1::WorkBindingListResponsePayload, ToolError>
        {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::WorkBindingList);
            serde_json::from_value(json!({ "bindings": [] }))
                .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn work_binding_create(
            &self,
            payload: nession_protocol::contracts::work::v1::WorkBindingCreatePayload,
        ) -> Result<
            nession_protocol::contracts::work::v1::WorkBindingCreateResponsePayload,
            ToolError,
        > {
            let value = serde_json::to_value(&payload)
                .map_err(|error| ToolError::backend(error.to_string()))?;
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::WorkBindingCreate(value));
            serde_json::from_value(json!({
                "success": true,
                "binding": {
                    "binding_id": "wb-11111111-1111-4111-8111-111111111111",
                    "work_ref_kind": payload.work_ref_kind,
                    "work_ref_key": payload.work_ref_key,
                    "agent_id": payload.agent_id,
                    "session_id": payload.session_id,
                    "instance_id": payload.instance_id,
                    "relation_state": payload.relation_state.unwrap_or_default(),
                    "sort_order": payload.sort_order,
                    "dispatch_meta": payload.dispatch_meta,
                    "bound_at": 1,
                    "updated_at": 1
                }
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn work_binding_update(
            &self,
            payload: nession_protocol::contracts::work::v1::WorkBindingUpdatePayload,
        ) -> Result<
            nession_protocol::contracts::work::v1::WorkBindingUpdateResponsePayload,
            ToolError,
        > {
            let value = serde_json::to_value(&payload)
                .map_err(|error| ToolError::backend(error.to_string()))?;
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::WorkBindingUpdate(value));
            serde_json::from_value(json!({
                "success": true,
                "binding": {
                    "binding_id": payload.binding_id,
                    "work_ref_kind": "github_issue",
                    "work_ref_key": "github.com/org/repo#1",
                    "agent_id": "agent-1",
                    "session_id": "agent-1:dev",
                    "instance_id": "inst-1",
                    "relation_state": payload.relation_state,
                    "sort_order": payload.sort_order,
                    "dispatch_meta": payload.dispatch_meta,
                    "bound_at": 1,
                    "updated_at": 2
                }
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn work_binding_delete(
            &self,
            payload: nession_protocol::contracts::work::v1::WorkBindingDeletePayload,
        ) -> Result<
            nession_protocol::contracts::work::v1::WorkBindingDeleteResponsePayload,
            ToolError,
        > {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::WorkBindingDelete(payload.binding_id));
            serde_json::from_value(json!({ "success": true }))
                .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn memory_status(
            &self,
            payload: nession_protocol::contracts::memory::v1::ServerMemoryStatusPayload,
        ) -> Result<
            nession_protocol::contracts::memory::v1::ServerMemoryStatusResponsePayload,
            ToolError,
        > {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::MemoryStatus(payload.project_id, payload.agent_id));
            serde_json::from_value(json!({
                "success": true,
                "policy": null,
                "shard_catalog": null,
                "policies": [],
                "agents": []
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn memory_search(
            &self,
            payload: nession_protocol::contracts::memory::v1::ServerMemorySearchPayload,
        ) -> Result<
            nession_protocol::contracts::memory::v1::ServerMemorySearchResponsePayload,
            ToolError,
        > {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::MemorySearch(payload.agent_id, payload.text));
            serde_json::from_value(json!({
                "success": true,
                "hits": [],
                "coverage": [],
                "complete": true
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn memory_retrieve(
            &self,
            payload: nession_protocol::contracts::memory::v1::ServerMemoryRetrievePayload,
        ) -> Result<
            nession_protocol::contracts::memory::v1::ServerMemoryRetrieveResponsePayload,
            ToolError,
        > {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::MemoryRetrieve(
                    payload.agent_id,
                    payload.cold_fetch.is_some(),
                ));
            serde_json::from_value(json!({
                "success": true,
                "curated_records": [],
                "hot_conversations": [],
                "cold_archive_omitted": [],
                "cold_fetch_results": [],
                "coverage": {
                    "hot_included": 0,
                    "hot_budget_truncated": 0,
                    "cold_filtered": 0,
                    "pruned_or_unavailable": 0,
                    "absent_or_empty": 0,
                    "cold_segments_fetched": 0
                },
                "agents": [],
                "complete": true
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn memory_record_stage(
            &self,
            payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordStagePayload,
        ) -> Result<
            nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload,
            ToolError,
        > {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::MemoryStage(
                    payload.agent_id.clone(),
                    payload.record.memory_id.clone(),
                ));
            serde_json::from_value(json!({
                "success": true,
                "agent_id": payload.agent_id,
                "outcome": "staged",
                "record": null,
                "conflicted_ids": [],
                "superseded_ids": [],
                "fts_rebuilt": false
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn memory_record_promote(
            &self,
            payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordPromotePayload,
        ) -> Result<
            nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload,
            ToolError,
        > {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::MemoryPromote(
                    payload.agent_id.clone(),
                    payload.record.memory_id.clone(),
                ));
            serde_json::from_value(json!({
                "success": true,
                "agent_id": payload.agent_id,
                "outcome": "activated",
                "record": null,
                "conflicted_ids": [],
                "superseded_ids": [],
                "fts_rebuilt": true
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn memory_record_resolve(
            &self,
            payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordResolvePayload,
        ) -> Result<
            nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload,
            ToolError,
        > {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::MemoryResolve(
                    payload.agent_id.clone(),
                    payload.new_memory_id.clone(),
                ));
            serde_json::from_value(json!({
                "success": true,
                "agent_id": payload.agent_id,
                "outcome": "resolved",
                "record": null,
                "conflicted_ids": [],
                "superseded_ids": ["old-1"],
                "fts_rebuilt": true
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn memory_record_retract(
            &self,
            payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordRetractPayload,
        ) -> Result<
            nession_protocol::contracts::memory::v1::ServerMemoryRecordRetractResponsePayload,
            ToolError,
        > {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::MemoryRetract(
                    payload.agent_id.clone(),
                    payload.memory_id.clone(),
                ));
            serde_json::from_value(json!({
                "success": true,
                "agent_id": payload.agent_id,
                "memory_id": payload.memory_id,
                "status": "retracted",
                "retracted_at": "2027-01-01T00:00:00Z",
                "retracted_by": payload.retracted_by,
                "reason": payload.reason,
                "fts_removed": true
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }
        async fn worker_list(
            &self,
            _payload: nession_protocol::contracts::worker::v1::WorkerListPayload,
        ) -> Result<nession_protocol::contracts::worker::v1::WorkerListResponsePayload, ToolError>
        {
            serde_json::from_value(json!({ "workers": [worker_fixture()] }))
                .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn worker_get(
            &self,
            _payload: nession_protocol::contracts::worker::v1::WorkerGetPayload,
        ) -> Result<nession_protocol::contracts::worker::v1::WorkerGetResponsePayload, ToolError>
        {
            serde_json::from_value(json!({ "success": true, "worker": worker_fixture() }))
                .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn worker_create(
            &self,
            _payload: nession_protocol::contracts::worker::v1::WorkerCreatePayload,
        ) -> Result<nession_protocol::contracts::worker::v1::WorkerMutationResponsePayload, ToolError>
        {
            serde_json::from_value(json!({ "success": true, "worker": worker_fixture() }))
                .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn worker_update(
            &self,
            payload: nession_protocol::contracts::worker::v1::WorkerUpdatePayload,
        ) -> Result<nession_protocol::contracts::worker::v1::WorkerMutationResponsePayload, ToolError>
        {
            let mut w = worker_fixture();
            w["revision"] = json!(payload.expected_revision + 1);
            serde_json::from_value(json!({ "success": true, "worker": w }))
                .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn worker_run(
            &self,
            _payload: nession_protocol::contracts::worker::v1::WorkerRunPayload,
        ) -> Result<nession_protocol::contracts::worker::v1::WorkerRunResponsePayload, ToolError>
        {
            serde_json::from_value(json!({
                "success": true,
                "session_id": "agent-a:wrk-demo-123456",
                "agent_id": "agent-a",
                "session_name": "wrk-demo-123456",
                "instance_id": "inst-worker-1",
                "provider_entered": true,
                "prompt_submitted": true,
                "submission_receipt": "rcpt-1"
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn timer_list(
            &self,
            _payload: nession_protocol::contracts::timer::v1::TimerListPayload,
        ) -> Result<nession_protocol::contracts::timer::v1::TimerListResponsePayload, ToolError>
        {
            serde_json::from_value(json!({
                "timers": [{
                    "timer": timer_fixture(true, 1),
                    "assignment": timer_assignment_fixture(1)
                }]
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn timer_get(
            &self,
            _payload: nession_protocol::contracts::timer::v1::TimerGetPayload,
        ) -> Result<nession_protocol::contracts::timer::v1::TimerGetResponsePayload, ToolError>
        {
            serde_json::from_value(json!({
                "success": true,
                "timer": timer_fixture(true, 1),
                "assignment": timer_assignment_fixture(1)
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn timer_create(
            &self,
            _payload: nession_protocol::contracts::timer::v1::TimerCreatePayload,
        ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ToolError>
        {
            serde_json::from_value(json!({
                "success": true,
                "timer": timer_fixture(true, 1),
                "assignment": timer_assignment_fixture(1)
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn timer_update(
            &self,
            payload: nession_protocol::contracts::timer::v1::TimerUpdatePayload,
        ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ToolError>
        {
            serde_json::from_value(json!({
                "success": true,
                "timer": timer_fixture(payload.enabled, payload.expected_revision + 1),
                "assignment": timer_assignment_fixture(payload.expected_revision + 1)
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn timer_pause(
            &self,
            payload: nession_protocol::contracts::timer::v1::TimerPausePayload,
        ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ToolError>
        {
            serde_json::from_value(json!({
                "success": true,
                "timer": timer_fixture(false, payload.expected_revision + 1),
                "assignment": timer_assignment_fixture(payload.expected_revision + 1)
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn timer_resume(
            &self,
            payload: nession_protocol::contracts::timer::v1::TimerResumePayload,
        ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ToolError>
        {
            serde_json::from_value(json!({
                "success": true,
                "timer": timer_fixture(true, payload.expected_revision + 1),
                "assignment": timer_assignment_fixture(payload.expected_revision + 1)
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn timer_trigger(
            &self,
            _payload: nession_protocol::contracts::timer::v1::TimerTriggerNowPayload,
        ) -> Result<nession_protocol::contracts::timer::v1::TimerTriggerNowResponsePayload, ToolError>
        {
            serde_json::from_value(json!({
                "success": true,
                "run": timer_run_fixture("running")
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn timer_assignments(
            &self,
            _payload: nession_protocol::contracts::timer::v1::TimerAssignmentsPayload,
        ) -> Result<
            nession_protocol::contracts::timer::v1::TimerAssignmentsResponsePayload,
            ToolError,
        > {
            serde_json::from_value(json!({
                "assignments": [timer_assignment_fixture(1)]
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn timer_runs(
            &self,
            _payload: nession_protocol::contracts::timer::v1::TimerRunsListPayload,
        ) -> Result<nession_protocol::contracts::timer::v1::TimerRunsListResponsePayload, ToolError>
        {
            serde_json::from_value(json!({
                "success": true,
                "runs": [timer_run_fixture("completed")],
                "last_outcome": "completed"
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn timer_run_timeline(
            &self,
            _payload: nession_protocol::contracts::timer::v1::TimerRunTimelinePayload,
        ) -> Result<
            nession_protocol::contracts::timer::v1::TimerRunTimelineResponsePayload,
            ToolError,
        > {
            serde_json::from_value(json!({
                "success": true,
                "available": true,
                "events": [],
                "truncated": false
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn timer_run_log(
            &self,
            _payload: nession_protocol::contracts::timer::v1::TimerRunLogPayload,
        ) -> Result<nession_protocol::contracts::timer::v1::TimerRunLogResponsePayload, ToolError>
        {
            serde_json::from_value(json!({
                "success": true,
                "available": true,
                "chunks": [],
                "next_offset": 0,
                "has_more": false,
                "truncated": false
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn timer_keep_session(
            &self,
            _payload: nession_protocol::contracts::timer::v1::TimerKeepSessionPayload,
        ) -> Result<
            nession_protocol::contracts::timer::v1::TimerKeepSessionResponsePayload,
            ToolError,
        > {
            let mut run = timer_run_fixture("running");
            run["keep_session"] = json!(true);
            serde_json::from_value(json!({ "success": true, "run": run }))
                .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn timer_cancel_run(
            &self,
            _payload: nession_protocol::contracts::timer::v1::TimerCancelRunPayload,
        ) -> Result<nession_protocol::contracts::timer::v1::TimerCancelRunResponsePayload, ToolError>
        {
            serde_json::from_value(json!({
                "success": true,
                "run": timer_run_fixture("cancelled")
            }))
            .map_err(|error| ToolError::backend(error.to_string()))
        }
    }

    fn worker_fixture() -> Value {
        json!({
            "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000",
            "name": "Fixture Worker",
            "description": "Reusable worker fixture",
            "revision": 1,
            "target": {
                "kind": "direct",
                "agent_id": "agent-a",
                "working_dir": "/srv/app"
            },
            "env_selection": {
                "kind": "replace",
                "env_files": ["base.env"]
            },
            "permission_scope": "read_only",
            "provider_id": "claude-code",
            "launch_mode": "managed_acp",
            "base_prompt": "Run checks.",
            "cleanup_policy": "reclaim_on_success",
            "default_timeout_seconds": 900,
            "created_at_ms": 1,
            "updated_at_ms": 1
        })
    }

    fn timer_fixture(enabled: bool, revision: u64) -> Value {
        json!({
            "timer_id": "timer-daily-review",
            "owner": { "kind": "user", "owner_id": "owner-1" },
            "name": "Daily Review",
            "schedule": { "kind": "interval", "every_seconds": 3600 },
            "executor": {
                "executor_type": "worker_execution",
                "executor_version": 1,
                "config_revision": 1,
                "config": {
                    "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000",
                    "version_mode": "follow_latest"
                }
            },
            "placement_policy": { "kind": "agent", "agent_id": "agent-a" },
            "execution_policy": {
                "connectivity_mode": { "kind": "online_required" },
                "overlap": { "kind": "skip" },
                "timeout_seconds": 300,
                "max_retries": 0,
                "missed_slot": "skip",
                "missing_target": "block"
            },
            "enabled": enabled,
            "revision": revision,
            "created_at_ms": 1,
            "updated_at_ms": 1
        })
    }

    fn timer_assignment_fixture(revision: u64) -> Value {
        json!({
            "timer_id": "timer-daily-review",
            "agent_id": "agent-a",
            "epoch": 1,
            "desired_revision": revision,
            "applied_revision": revision,
            "deployment_status": "ready",
            "updated_at_ms": 1
        })
    }

    fn timer_run_fixture(status: &str) -> Value {
        json!({
            "run_id": "run-12345678",
            "timer_id": "timer-daily-review",
            "agent_id": "agent-a",
            "epoch": 1,
            "desired_revision": 1,
            "config_revision": 1,
            "planned_slot_ms": 1000,
            "idempotency_key": "idem-1",
            "trigger_source": "manual",
            "executor_type": "worker_execution",
            "executor_version": 1,
            "status": status,
            "attempt": 1,
            "created_at_ms": 1000,
            "possible_external_side_effect": false,
            "exactly_once_guaranteed": false,
            "local_log_retained": true,
            "updated_at_ms": 1000
        })
    }

    #[async_trait]
    impl NodeBackend for Recording {
        async fn list_sessions(&self, agent_id: &str) -> Result<SessionListOutput, ToolError> {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::ListSessions(agent_id.to_string()));
            let sessions = self.node_sessions.lock().expect("node sessions").clone();
            serde_json::from_value(sessions).map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn create_session(
            &self,
            _agent_id: &str,
            _name: &str,
            _working_dir: Option<&str>,
            _initial_metadata: Option<&SessionInitialMetadata>,
            _parent: Option<&SessionRef>,
        ) -> Result<SessionCreatedOutput, ToolError> {
            panic!("external Session creation must pass through the Server")
        }

        async fn kill_session(
            &self,
            agent_id: &str,
            name: &str,
            expected_instance_id: &str,
        ) -> Result<SessionKillResponse, ToolError> {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::KillSession(
                    agent_id.to_string(),
                    name.to_string(),
                    expected_instance_id.to_string(),
                ));
            serde_json::from_value(json!({ "name": name }))
                .map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn capture_session(
            &self,
            agent_id: &str,
            request: SessionCapturePayload,
        ) -> Result<SessionCaptureResponse, ToolError> {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::CaptureSession(
                    agent_id.to_string(),
                    request.name.clone(),
                    request.expected_instance_id.clone(),
                    request.mode,
                    request.history_lines,
                ));
            let explicit = self.capture_reply.lock().expect("capture reply").clone();
            let reply = explicit.unwrap_or_else(|| {
                json!({
                    "name": request.name,
                    "instance_id": request.expected_instance_id,
                    "snapshot_id": "snapshot-fixture",
                    "captured_at": "2026-01-01T00:00:00.000Z",
                    "mode": "text",
                    "rows": 2,
                    "cols": 2,
                    "cursor": { "row": 0, "col": 0, "known": true },
                    "history_lines_returned": 0,
                    "history_truncated": false,
                    "text": { "screen": "ok", "history": "", "history_omitted": false }
                })
            });
            serde_json::from_value(reply).map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn input_session(
            &self,
            agent_id: &str,
            request: SessionInputPayload,
        ) -> Result<SessionInputResponse, ToolError> {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::InputSession(
                    agent_id.to_string(),
                    request.name.clone(),
                    request.expected_instance_id.clone(),
                    request.actions.clone(),
                    request.take_control,
                ));
            let reply = self.input_reply.lock().expect("input reply").clone();
            serde_json::from_value(reply).map_err(|error| ToolError::backend(error.to_string()))
        }

        async fn get_session_metadata(
            &self,
            agent_id: &str,
            name: &str,
        ) -> Result<SessionMetadataResponse, ToolError> {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::GetSessionMetadata(
                    agent_id.to_string(),
                    name.to_string(),
                ));
            self.metadata_reply()
        }

        async fn update_session_metadata(
            &self,
            agent_id: &str,
            request: SessionMetadataPatchPayload,
        ) -> Result<SessionMetadataResponse, ToolError> {
            self.calls
                .lock()
                .expect("recording lock")
                .push(Recorded::UpdateSessionMetadata(
                    agent_id.to_string(),
                    request,
                ));
            self.metadata_reply()
        }
    }

    /// A context over one shared recorder.
    pub fn context(recorder: &Arc<Recording>) -> ToolContext {
        let cluster: Arc<dyn ClusterBackend> = recorder.clone();
        let node: Arc<dyn NodeBackend> = recorder.clone();
        ToolContext::new(cluster, node)
    }

    /// Arbitrary valid argument object.
    pub fn arguments(value: Value) -> serde_json::Map<String, Value> {
        value.as_object().expect("object arguments").clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::test_support::{arguments, context, Recording};
    use nession_protocol::contracts::session::v1::SessionKillResponse;
    use std::collections::HashSet;
    use std::sync::Arc;

    #[test]
    fn registry_advertises_session_and_env_tools() {
        let catalog = registry().expect("registry");
        let names: Vec<_> = catalog
            .list()
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect();
        assert_eq!(names, TOOL_NAMES);
    }

    #[test]
    fn every_registered_tool_advertises_a_documented_output_contract() {
        let catalog = registry().expect("registry");
        let tools = catalog.list();
        assert_eq!(
            tools.len(),
            60,
            "the catalog is exactly 60 baseline Tools (22 session/project/env + 1 deprecated alias + 6 image/mount + 8 work + 5 worker + 13 timer + 5 memory)"
        );
        for tool in tools {
            let input_schema = serde_json::Value::Object((*tool.input_schema).clone());
            let connector_errors =
                crate::schema_normalize::validate_connector_input_schema(&tool.name, &input_schema);
            assert!(
                connector_errors.is_empty(),
                "baseline tool `{}` failed strict connector input validation: {connector_errors:?}",
                tool.name
            );
            let schema = tool
                .output_schema
                .as_ref()
                .unwrap_or_else(|| panic!("`{}` has no outputSchema", tool.name));
            let schema = serde_json::Value::Object((**schema).clone());
            assert_eq!(schema["type"], "object", "{}", tool.name);
            let properties = schema["properties"]
                .as_object()
                .unwrap_or_else(|| panic!("`{}` declares no fields", tool.name));
            assert!(!properties.is_empty(), "{}", tool.name);
            assert_documented(&schema, &schema, "", &mut HashSet::new());
            let doc_errors = crate::schema_normalize::validate_documented_schema(
                &tool.name,
                "outputSchema",
                &schema,
            );
            assert!(
                doc_errors.is_empty(),
                "baseline tool `{}` outputSchema violations: {doc_errors:?}",
                tool.name
            );
        }
    }

    /// Every output field the Registry advertises must carry the description
    /// its Rust owner declared. A generated schema without descriptions would
    /// leave the Documents reader unable to explain the field (`#3735` SC-04).
    fn assert_documented(
        root: &serde_json::Value,
        node: &serde_json::Value,
        path: &str,
        trail: &mut HashSet<String>,
    ) {
        let node = resolve_ref(root, node, trail);
        if let Some(properties) = node
            .get("properties")
            .and_then(serde_json::Value::as_object)
        {
            for (name, property) in properties {
                let resolved = resolve_ref(root, property, trail);
                let description = property
                    .get("description")
                    .or_else(|| resolved.get("description"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                assert!(
                    !description.is_empty(),
                    "output field `{path}.{name}` has no authoritative description"
                );
                let next = if path.is_empty() {
                    name.clone()
                } else {
                    format!("{path}.{name}")
                };
                assert_documented(root, resolved, &next, trail);
                if let Some(items) = resolved.get("items") {
                    assert_documented(root, items, &format!("{next}[]"), trail);
                }
            }
        }
        for key in ["anyOf", "oneOf", "allOf"] {
            if let Some(branches) = node.get(key).and_then(serde_json::Value::as_array) {
                for branch in branches {
                    assert_documented(root, branch, path, trail);
                }
            }
        }
    }

    fn resolve_ref<'a>(
        root: &'a serde_json::Value,
        node: &'a serde_json::Value,
        trail: &mut HashSet<String>,
    ) -> &'a serde_json::Value {
        let mut current = node;
        loop {
            let Some(reference) = current.get("$ref").and_then(serde_json::Value::as_str) else {
                return current;
            };
            if !trail.insert(reference.to_string()) {
                return current;
            }
            let Some(target) = root.pointer(&reference[1..]) else {
                return current;
            };
            current = target;
        }
    }

    #[tokio::test]
    async fn representative_success_replies_conform_to_their_declared_output() {
        let recorder = Arc::new(Recording::default());
        let catalog = registry().expect("registry");
        let calls = [
            ("nession_server_list_agents", serde_json::json!({})),
            ("nession_server_project_list", serde_json::json!({})),
            (
                "nession_server_project_get",
                serde_json::json!({
                    "project_id": "project-123e4567-e89b-42d3-a456-426614174000"
                }),
            ),
            (
                "nession_server_project_create",
                serde_json::json!({
                    "request_id": "11111111-1111-4111-8111-111111111111",
                    "name": "Fixture Project"
                }),
            ),
            (
                "nession_server_project_update",
                serde_json::json!({
                    "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
                    "expected_revision": 1,
                    "name": "Fixture Updated"
                }),
            ),
            (
                "nession_server_project_location_upsert",
                serde_json::json!({
                    "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
                    "expected_revision": 1,
                    "request_id": "22222222-2222-4222-8222-222222222222",
                    "kind": { "type": "existing", "agent_id": "agent-1", "path": "/srv/new" }
                }),
            ),
            (
                "nession_server_project_location_observe",
                serde_json::json!({
                    "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
                    "location_id": "loc-00000000-0000-4000-8000-000000000001"
                }),
            ),
            (
                "nession_server_project_session_list",
                serde_json::json!({
                    "project_id": "project-123e4567-e89b-42d3-a456-426614174000"
                }),
            ),
            (
                "nession_session_create",
                serde_json::json!({
                    "scope": {"kind":"project", "project_id":"project-123e4567-e89b-42d3-a456-426614174000"},
                    "attempt_id":"11111111-1111-4111-8111-111111111111",
                    "agent_id": "agent-a",
                    "name": "dev",
                    "target": { "kind": "existing", "working_dir": "/srv/project" }
                }),
            ),
            (
                "nession_server_project_session_create",
                serde_json::json!({
                    "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
                    "agent_id": "agent-a",
                    "name": "dev-legacy",
                    "target": { "kind": "existing", "working_dir": "/srv/project" }
                }),
            ),
            ("nession_server_env_list", serde_json::json!({})),
            (
                "nession_server_env_get",
                serde_json::json!({ "name": "prod.env" }),
            ),
            (
                "nession_server_env_write",
                serde_json::json!({ "name": "prod.env", "content": "A=1" }),
            ),
            (
                "nession_server_env_delete",
                serde_json::json!({ "name": "prod.env" }),
            ),
            (
                "nession_server_session_env_binding_get",
                serde_json::json!({ "session_id": "agent-a:dev" }),
            ),
            (
                "nession_server_session_env_binding_set",
                serde_json::json!({
                    "session_id": "agent-a:dev",
                    "expected_revision": 0,
                    "profiles": []
                }),
            ),
            (
                "nession_server_session_env_binding_reapply",
                serde_json::json!({ "session_id": "agent-a:dev", "expected_revision": 0 }),
            ),
            (
                "nession_server_image_pull_policy_get",
                serde_json::json!({}),
            ),
            ("nession_server_worker_list", serde_json::json!({})),
            (
                "nession_server_worker_get",
                serde_json::json!({ "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000" }),
            ),
            (
                "nession_server_worker_create",
                serde_json::json!({
                    "name": "Fixture Worker",
                    "target": { "kind": "direct", "agent_id": "agent-a", "working_dir": "/srv/app" },
                    "env_selection": { "kind": "replace", "env_files": ["base.env"] },
                    "provider_id": "claude-code",
                    "base_prompt": "Run checks."
                }),
            ),
            (
                "nession_server_worker_update",
                serde_json::json!({
                    "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000",
                    "expected_revision": 1,
                    "name": "Fixture Worker v2",
                    "target": { "kind": "direct", "agent_id": "agent-a", "working_dir": "/srv/app" },
                    "env_selection": { "kind": "replace", "env_files": ["base.env"] },
                    "provider_id": "claude-code",
                    "base_prompt": "Run checks."
                }),
            ),
            (
                "nession_server_worker_run",
                serde_json::json!({
                    "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000"
                }),
            ),
            ("nession_server_timer_list", serde_json::json!({})),
            (
                "nession_server_timer_get",
                serde_json::json!({ "timer_id": "timer-daily-review" }),
            ),
            (
                "nession_server_timer_create",
                serde_json::json!({
                    "owner": { "kind": "user", "owner_id": "owner-1" },
                    "name": "Daily Review",
                    "schedule": { "kind": "interval", "every_seconds": 3600 },
                    "execution": {
                        "kind": "worker_execution",
                        "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000"
                    },
                    "placement_policy": { "kind": "agent", "agent_id": "agent-a" }
                }),
            ),
            (
                "nession_server_timer_update",
                serde_json::json!({
                    "timer_id": "timer-daily-review",
                    "expected_revision": 1,
                    "name": "Daily Review v2",
                    "schedule": { "kind": "interval", "every_seconds": 3600 },
                    "execution": {
                        "kind": "worker_execution",
                        "worker_id": "worker-123e4567-e89b-42d3-a456-426614174000"
                    },
                    "placement_policy": { "kind": "agent", "agent_id": "agent-a" }
                }),
            ),
            (
                "nession_server_timer_pause",
                serde_json::json!({ "timer_id": "timer-daily-review", "expected_revision": 1 }),
            ),
            (
                "nession_server_timer_resume",
                serde_json::json!({ "timer_id": "timer-daily-review", "expected_revision": 2 }),
            ),
            (
                "nession_server_timer_trigger",
                serde_json::json!({ "timer_id": "timer-daily-review", "idempotency_key": "idem-1" }),
            ),
            ("nession_server_timer_assignments", serde_json::json!({})),
            (
                "nession_server_timer_runs",
                serde_json::json!({ "timer_id": "timer-daily-review" }),
            ),
            (
                "nession_server_timer_run_timeline",
                serde_json::json!({ "timer_id": "timer-daily-review", "run_id": "run-12345678" }),
            ),
            (
                "nession_server_timer_run_log",
                serde_json::json!({ "timer_id": "timer-daily-review", "run_id": "run-12345678" }),
            ),
            (
                "nession_server_timer_keep_session",
                serde_json::json!({ "timer_id": "timer-daily-review", "run_id": "run-12345678" }),
            ),
            (
                "nession_server_timer_cancel_run",
                serde_json::json!({ "timer_id": "timer-daily-review", "run_id": "run-12345678" }),
            ),
            ("nession_memory_status", serde_json::json!({})),
            (
                "nession_memory_search",
                serde_json::json!({ "text": "SQLite" }),
            ),
            (
                "nession_memory_retrieve",
                serde_json::json!({ "query_text": "WAL" }),
            ),
            (
                "nession_memory_curate",
                serde_json::json!({
                    "action": "stage",
                    "agent_id": "agent-a",
                    "memory_id": "mem-1",
                    "kind": "fact",
                    "scope": "global",
                    "claim_key": "k",
                    "body_md": "fact"
                }),
            ),
            (
                "nession_memory_retract",
                serde_json::json!({
                    "agent_id": "agent-a",
                    "memory_id": "mem-1",
                    "reason": "obsolete",
                    "retracted_by": "operator"
                }),
            ),
            (
                "nession_agent_list_sessions",
                serde_json::json!({ "agent_id": "agent-a" }),
            ),
            (
                "nession_agent_kill_session",
                serde_json::json!({
                    "agent_id": "agent-a",
                    "name": "dev",
                    "expected_instance_id": "instance-a"
                }),
            ),
            (
                "nession_agent_session_capture",
                serde_json::json!({
                    "agent_id": "agent-a",
                    "name": "dev",
                    "expected_instance_id": "instance-a"
                }),
            ),
            (
                "nession_agent_session_input",
                serde_json::json!({
                    "agent_id": "agent-a",
                    "name": "dev",
                    "expected_instance_id": "instance-a",
                    "actions": [{ "type": "text", "text": "x" }]
                }),
            ),
            (
                "nession_agent_get_session_metadata",
                serde_json::json!({ "agent_id": "agent-a", "name": "dev" }),
            ),
            (
                "nession_agent_update_session_metadata",
                serde_json::json!({
                    "agent_id": "agent-a",
                    "name": "dev",
                    "expected_instance_id": "instance-a",
                    "expected_revision": 0,
                    "patch": { "description": "Next step" }
                }),
            ),
        ];
        assert_eq!(calls.len(), 47);
        for (name, input) in calls {
            let reply = catalog
                .call(&context(&recorder), name, Some(arguments(input)))
                .await
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            let tool = catalog
                .list()
                .into_iter()
                .find(|tool| tool.name == name)
                .unwrap_or_else(|| panic!("{name} is registered"));
            let schema = serde_json::Value::Object((*tool.output_schema.expect("output")).clone());
            let reply = reply
                .as_object()
                .unwrap_or_else(|| panic!("{name} returned a non-object success reply"));
            let declared = schema["properties"].as_object().expect("properties");
            for key in reply.keys() {
                assert!(
                    declared.contains_key(key),
                    "{name} returned undeclared output field `{key}`"
                );
            }
            if let Some(required) = schema["required"].as_array() {
                for key in required {
                    let key = key.as_str().expect("required name");
                    assert!(
                        reply.contains_key(key),
                        "{name} omitted required output field `{key}`"
                    );
                }
            }
        }
    }

    #[test]
    fn a_success_reply_missing_or_mistyping_a_required_field_is_refused() {
        // The typed reply is the runtime contract; a host cannot hand the
        // service a success payload that omits a required declared field
        // (`#3735` SC-01 negative fixture).
        assert!(serde_json::from_value::<SessionKillResponse>(serde_json::json!({})).is_err());
        assert!(
            serde_json::from_value::<SessionKillResponse>(serde_json::json!({ "name": 7 }))
                .is_err()
        );
        assert!(serde_json::from_value::<SessionKillResponse>(
            serde_json::json!({ "name": "dev" })
        )
        .is_ok());
    }
}
