//! The two semantic backend seams (`#3264`, `#3735`).
//!
//! A Tool's semantic owner decides which seam it uses — never where the MCP
//! endpoint happens to run:
//!
//! * [`ClusterBackend`] answers **Server-owned discovery** and ENV/binding
//!   management.
//! * [`NodeBackend`] answers **Agent-owned Session state**: the real tmux
//!   Sessions of one explicitly named Agent.
//!
//! Every seam method returns a **typed success reply** (`#3735`). The type is
//! either the authoritative Protocol contract the owner already serves
//! (`WebAgentsListResponse`, `ClientEnv*ResponsePayload`,
//! `ClientSessionEnvBindingResponsePayload`, `SessionKillResponse`) or, where
//! hosting modes project one owner's state differently, the stabilized MCP
//! projection owned by the Tool module. A host adapter deserializes or builds
//! that type before the Tool can advertise or return it, so an untyped owner
//! reply cannot become a successful MCP result.
//!
//! A backend does not decide a Tool name, schema, validation or result shape —
//! those live with the Tool module — and it never sees the inbound MCP token.

use async_trait::async_trait;
use nession_protocol::contracts::agent::v1::WebAgentsListResponse;
use nession_protocol::contracts::env::v1::{
    ClientEnvDeletePayload, ClientEnvDeleteResponsePayload, ClientEnvGetPayload,
    ClientEnvGetResponsePayload, ClientEnvListResponsePayload, ClientEnvWritePayload,
    ClientEnvWriteResponsePayload,
};
use nession_protocol::contracts::mcp::v1::McpAgentCapability;
use nession_protocol::contracts::project::v1::{
    ProjectGetPayload, ProjectGetResponsePayload, ProjectListResponsePayload,
};
use nession_protocol::contracts::session::v1::{
    ClientSessionCreatePayload, ClientSessionCreateResponsePayload,
    ClientSessionEnvBindingGetPayload, ClientSessionEnvBindingReapplyPayload,
    ClientSessionEnvBindingResponsePayload, ClientSessionEnvBindingSetPayload,
    SessionCapturePayload, SessionCaptureResponse, SessionInitialMetadata, SessionInputPayload,
    SessionInputResponse, SessionKillResponse, SessionMetadataPatchPayload,
    SessionMetadataResponse, SessionRef, WebSessionsListResponse,
};
use serde_json::{Map, Value};

use crate::error::ToolError;

/// The per-Agent capability evidence a routing host can read (`#4825`).
///
/// `None` from [`ClusterBackend::mcp_capabilities`] means the host has no
/// capability view (a pre-#4825 Server, or a local catalog that does not
/// advertise remote targets). A distributed read then classifies only what it
/// observed, instead of inventing an `unsupported` state.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpCapabilitySnapshot {
    /// One row per registered Agent, including Agents with no validated
    /// manifest.
    pub agents: Vec<McpAgentCapability>,
    /// The Server's fingerprint of these contract facts, excluding liveness.
    pub revision: Option<String>,
}
use crate::tools::nession_agent_create_session::SessionCreatedOutput;
use crate::tools::nession_agent_list_sessions::SessionListOutput;

/// The Server-owned cluster view.
///
/// The Server owns registry discovery, Project declarations, ENV-file
/// inventory and mutation, and Project-context Session orchestration.
/// Agent-owned Session lifecycle and live state remain on the Node seam.
#[async_trait]
pub trait ClusterBackend: Send + Sync {
    /// `nession_server_list_agents` — the Server registry's Agent view.
    async fn list_agents(&self) -> Result<WebAgentsListResponse, ToolError>;

    /// Per-Agent Tool capability evidence (`#4825`).
    ///
    /// A routing host uses this to classify offline/unsupported/incompatible
    /// candidates before fan-out, so a partial search can say which Agents did
    /// not answer and why. The default `Ok(None)` is a truthful "this host has
    /// no capability view", not evidence that every target is incompatible.
    async fn mcp_capabilities(&self) -> Result<Option<McpCapabilitySnapshot>, ToolError> {
        Ok(None)
    }

    /// The Server's `server.session.list` view for Project association reads.
    ///
    /// This is the Server query behind Project-scoped Session listing and the
    /// optional Server enrichment of Agent Session state. Each entry's
    /// `project_id` is the Server's **current authoritative** association for
    /// that Session incarnation; an absent value is a confirmed non-association
    /// for a Session the Server listed.
    async fn list_sessions(
        &self,
        agent_id: Option<&str>,
        force: bool,
    ) -> Result<WebSessionsListResponse, ToolError>;

    /// `nession_server_project_list` — every Project declaration. A failed
    /// read is an error, never an empty collection.
    async fn project_list(&self) -> Result<ProjectListResponsePayload, ToolError>;

    /// `nession_server_project_get` — one Project declaration by identity.
    async fn project_get(
        &self,
        payload: ProjectGetPayload,
    ) -> Result<ProjectGetResponsePayload, ToolError>;

    /// `nession_server_project_create` — create a new Project declaration (#5820).
    async fn project_create(
        &self,
        _payload: nession_protocol::contracts::project::v1::ProjectCreatePayload,
    ) -> Result<nession_protocol::contracts::project::v1::ProjectCreateResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot create Projects on the Server",
        ))
    }

    /// `nession_server_project_update` — guarded partial metadata patch (#5820).
    async fn project_update(
        &self,
        _payload: nession_protocol::contracts::project::v1::ProjectUpdatePayload,
    ) -> Result<nession_protocol::contracts::project::v1::ProjectUpdateResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot update Projects on the Server",
        ))
    }

    /// `nession_server_project_location_upsert` (create branch) — create one unified Location (#5820).
    async fn project_location_create(
        &self,
        _payload: nession_protocol::contracts::project::v1::ProjectLocationCreatePayload,
    ) -> Result<
        nession_protocol::contracts::project::v1::ProjectLocationCreateResponsePayload,
        ToolError,
    > {
        Err(ToolError::unavailable(
            "this MCP host cannot create Project Locations on the Server",
        ))
    }

    /// `nession_server_project_location_upsert` (update branch) — update one unified Location (#5820).
    async fn project_location_update(
        &self,
        _payload: nession_protocol::contracts::project::v1::ProjectLocationUpdatePayload,
    ) -> Result<
        nession_protocol::contracts::project::v1::ProjectLocationUpdateResponsePayload,
        ToolError,
    > {
        Err(ToolError::unavailable(
            "this MCP host cannot update Project Locations on the Server",
        ))
    }

    /// `nession_server_project_location_observe` — live Agent observation for one Location (#5820).
    async fn project_location_observe(
        &self,
        _payload: nession_protocol::contracts::project::v1::ProjectLocationObservePayload,
    ) -> Result<
        nession_protocol::contracts::project::v1::ProjectLocationObserveResponsePayload,
        ToolError,
    > {
        Err(ToolError::unavailable(
            "this MCP host cannot observe Project Locations on the Server",
        ))
    }

    /// `nession_session_create` — Server admission for both Session scopes.
    ///
    /// Always routes through the Server's canonical `server.session.create`,
    /// which validates the Project and its Existing Location (or the Managed
    /// artifact grants), resolves Project defaults and persists the
    /// authoritative association. There is no direct-Agent route for this
    /// operation.
    async fn create_project_session(
        &self,
        payload: ClientSessionCreatePayload,
    ) -> Result<ClientSessionCreateResponsePayload, ToolError>;

    /// `nession_server_env_list` — server and online-agent file inventory.
    async fn env_list(&self) -> Result<ClientEnvListResponsePayload, ToolError>;

    /// `nession_server_env_get` — raw file content (potentially sensitive).
    async fn env_get(
        &self,
        payload: ClientEnvGetPayload,
    ) -> Result<ClientEnvGetResponsePayload, ToolError>;

    /// `nession_server_env_write` — canonical in-use/overwrite protection.
    async fn env_write(
        &self,
        payload: ClientEnvWritePayload,
    ) -> Result<ClientEnvWriteResponsePayload, ToolError>;

    /// `nession_server_env_delete` — canonical in-use/delete protection.
    async fn env_delete(
        &self,
        payload: ClientEnvDeletePayload,
    ) -> Result<ClientEnvDeleteResponsePayload, ToolError>;

    /// `nession_server_session_env_binding_get` — desired + observed state.
    async fn session_env_binding_get(
        &self,
        payload: ClientSessionEnvBindingGetPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError>;

    /// `nession_server_session_env_binding_set` — whole ordered replacement
    /// with the Server's durable revision compare-and-swap.
    async fn session_env_binding_set(
        &self,
        payload: ClientSessionEnvBindingSetPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError>;

    /// `nession_server_session_env_binding_reapply` — re-resolve the current
    /// selection at a new revision.
    async fn session_env_binding_reapply(
        &self,
        payload: ClientSessionEnvBindingReapplyPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError>;

    /// `nession_server_image_list` — list images in the canonical Server Catalog Library (#4930, #5791).
    async fn image_library_list(
        &self,
        _payload: nession_protocol::contracts::image::v1::ImageLibraryListPayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImageLibraryListResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot query the Server image library",
        ))
    }

    /// `nession_server_image_list` (inspect mode) — inspect one image in the canonical Server Catalog Library (#4930, #5791).
    async fn image_library_get(
        &self,
        _payload: nession_protocol::contracts::image::v1::ImageLibraryGetPayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImageLibraryGetResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot inspect images in the Server image library",
        ))
    }

    /// `nession_server_image_pull` (resolve step) — resolve an OCI reference on the Server (#4930).
    async fn image_pull_resolve(
        &self,
        _payload: nession_protocol::contracts::image::v1::ImagePullResolvePayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullResolveResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot resolve OCI image pulls on the Server",
        ))
    }

    /// `nession_server_image_pull` (submit mode) — import an OCI image into Server catalog (#4930).
    async fn image_pull_submit(
        &self,
        _payload: nession_protocol::contracts::image::v1::ImagePullSubmitPayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullSubmitResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot submit OCI image pulls on the Server",
        ))
    }

    /// `nession_server_image_pull` (status mode) — query OCI pull operation status (#4930).
    async fn image_pull_get(
        &self,
        _operation_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullGetResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot query OCI image pull status on the Server",
        ))
    }

    /// `nession_server_image_pull_policy_get` — read the Server's redacted
    /// effective OCI pull policy (#5790).
    async fn image_pull_policy_get(
        &self,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullPolicyGetResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot query the Server OCI pull policy",
        ))
    }

    /// `nession_server_work_list` — list Nession-owned Native Works (#5879).
    async fn work_list(
        &self,
        _payload: nession_protocol::contracts::work::v1::WorkListPayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkListResponsePayload, ToolError> {
        Err(ToolError::unavailable(
            "this MCP host cannot list Native Works on the Server",
        ))
    }

    /// `nession_server_work_get` — read one Nession-owned Native Work (#5879).
    async fn work_get(
        &self,
        _payload: nession_protocol::contracts::work::v1::WorkGetPayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkGetResponsePayload, ToolError> {
        Err(ToolError::unavailable(
            "this MCP host cannot read Native Works on the Server",
        ))
    }

    /// `nession_server_work_create` — create one Nession-owned Native Work (#5879).
    async fn work_create(
        &self,
        _payload: nession_protocol::contracts::work::v1::WorkCreatePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkCreateResponsePayload, ToolError> {
        Err(ToolError::unavailable(
            "this MCP host cannot create Native Works on the Server",
        ))
    }

    /// `nession_server_work_update` — update one Nession-owned Native Work (#5879).
    async fn work_update(
        &self,
        _payload: nession_protocol::contracts::work::v1::WorkUpdatePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkUpdateResponsePayload, ToolError> {
        Err(ToolError::unavailable(
            "this MCP host cannot update Native Works on the Server",
        ))
    }

    /// `nession_server_work_binding_list` — list pure-reference Work bindings (#5879).
    async fn work_binding_list(
        &self,
        _payload: nession_protocol::contracts::work::v1::WorkBindingListPayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkBindingListResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot list Work bindings on the Server",
        ))
    }

    /// `nession_server_work_binding_create` — bind a WorkRef to a Smart Session (#5879).
    async fn work_binding_create(
        &self,
        _payload: nession_protocol::contracts::work::v1::WorkBindingCreatePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkBindingCreateResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot create Work bindings on the Server",
        ))
    }

    /// `nession_server_work_binding_update` — update a Work binding (#5879).
    async fn work_binding_update(
        &self,
        _payload: nession_protocol::contracts::work::v1::WorkBindingUpdatePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkBindingUpdateResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot update Work bindings on the Server",
        ))
    }

    /// `nession_server_work_binding_delete` — delete a Work binding (#5879).
    async fn work_binding_delete(
        &self,
        _payload: nession_protocol::contracts::work::v1::WorkBindingDeletePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkBindingDeleteResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot delete Work bindings on the Server",
        ))
    }

    /// `nession_server_worker_list` — list Server-owned Workers (#5884).
    async fn worker_list(
        &self,
        _payload: nession_protocol::contracts::worker::v1::WorkerListPayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerListResponsePayload, ToolError> {
        Err(ToolError::unavailable(
            "this MCP host cannot list Workers on the Server",
        ))
    }

    /// `nession_server_worker_get` — read one Worker definition (#5884).
    async fn worker_get(
        &self,
        _payload: nession_protocol::contracts::worker::v1::WorkerGetPayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerGetResponsePayload, ToolError> {
        Err(ToolError::unavailable(
            "this MCP host cannot read Workers on the Server",
        ))
    }

    /// `nession_server_worker_create` — create a Worker definition (#5884).
    async fn worker_create(
        &self,
        _payload: nession_protocol::contracts::worker::v1::WorkerCreatePayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerMutationResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot create Workers on the Server",
        ))
    }

    /// `nession_server_worker_update` — CAS-guarded Worker update (#5884).
    async fn worker_update(
        &self,
        _payload: nession_protocol::contracts::worker::v1::WorkerUpdatePayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerMutationResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot update Workers on the Server",
        ))
    }

    /// `nession_server_worker_run` — launch a Session from a Worker (#5884).
    async fn worker_run(
        &self,
        _payload: nession_protocol::contracts::worker::v1::WorkerRunPayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerRunResponsePayload, ToolError> {
        Err(ToolError::unavailable(
            "this MCP host cannot run Workers on the Server",
        ))
    }

    /// `nession_server_timer_list` — list Server-owned Timers (#5884).
    async fn timer_list(
        &self,
        _payload: nession_protocol::contracts::timer::v1::TimerListPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerListResponsePayload, ToolError> {
        Err(ToolError::unavailable(
            "this MCP host cannot list Timers on the Server",
        ))
    }

    /// `nession_server_timer_get` — read one Timer definition and assignment (#5884).
    async fn timer_get(
        &self,
        _payload: nession_protocol::contracts::timer::v1::TimerGetPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerGetResponsePayload, ToolError> {
        Err(ToolError::unavailable(
            "this MCP host cannot read Timers on the Server",
        ))
    }

    /// `nession_server_timer_create` — create a Timer definition (#5884).
    async fn timer_create(
        &self,
        _payload: nession_protocol::contracts::timer::v1::TimerCreatePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot create Timers on the Server",
        ))
    }

    /// `nession_server_timer_update` — CAS-guarded Timer update (#5884).
    async fn timer_update(
        &self,
        _payload: nession_protocol::contracts::timer::v1::TimerUpdatePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot update Timers on the Server",
        ))
    }

    /// `nession_server_timer_pause` — CAS-guarded Timer pause (#5884).
    async fn timer_pause(
        &self,
        _payload: nession_protocol::contracts::timer::v1::TimerPausePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot pause Timers on the Server",
        ))
    }

    /// `nession_server_timer_resume` — CAS-guarded Timer resume (#5884).
    async fn timer_resume(
        &self,
        _payload: nession_protocol::contracts::timer::v1::TimerResumePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot resume Timers on the Server",
        ))
    }

    /// `nession_server_timer_trigger` — manually trigger a Timer run (#5884).
    async fn timer_trigger(
        &self,
        _payload: nession_protocol::contracts::timer::v1::TimerTriggerNowPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerTriggerNowResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot trigger Timers on the Server",
        ))
    }

    /// `nession_server_timer_assignments` — list Timer realization assignments (#5884).
    async fn timer_assignments(
        &self,
        _payload: nession_protocol::contracts::timer::v1::TimerAssignmentsPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerAssignmentsResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot list Timer assignments on the Server",
        ))
    }

    /// `nession_server_timer_runs` — list sanitized Timer run history (#5884).
    async fn timer_runs(
        &self,
        _payload: nession_protocol::contracts::timer::v1::TimerRunsListPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerRunsListResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot list Timer runs on the Server",
        ))
    }

    /// `nession_server_timer_run_timeline` — fetch Agent-local run timeline (#5884).
    async fn timer_run_timeline(
        &self,
        _payload: nession_protocol::contracts::timer::v1::TimerRunTimelinePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerRunTimelineResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot fetch Timer run timelines on the Server",
        ))
    }

    /// `nession_server_timer_run_log` — fetch bounded Agent-local run log (#5884).
    async fn timer_run_log(
        &self,
        _payload: nession_protocol::contracts::timer::v1::TimerRunLogPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerRunLogResponsePayload, ToolError> {
        Err(ToolError::unavailable(
            "this MCP host cannot fetch Timer run logs on the Server",
        ))
    }

    /// `nession_server_timer_keep_session` — pin a Timer-launched Session (#5884).
    async fn timer_keep_session(
        &self,
        _payload: nession_protocol::contracts::timer::v1::TimerKeepSessionPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerKeepSessionResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot pin Timer Sessions on the Server",
        ))
    }

    /// `nession_server_timer_cancel_run` — cancel an active Timer run (#5884).
    async fn timer_cancel_run(
        &self,
        _payload: nession_protocol::contracts::timer::v1::TimerCancelRunPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerCancelRunResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot cancel Timer runs on the Server",
        ))
    }

    /// `nession_memory_status` — read Memory policy, shard catalog, and node status (#5894).
    async fn memory_status(
        &self,
        _payload: nession_protocol::contracts::memory::v1::ServerMemoryStatusPayload,
    ) -> Result<nession_protocol::contracts::memory::v1::ServerMemoryStatusResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot query Memory status on the Server",
        ))
    }

    /// `nession_memory_search` — search active curated Memory across nodes (#5894).
    async fn memory_search(
        &self,
        _payload: nession_protocol::contracts::memory::v1::ServerMemorySearchPayload,
    ) -> Result<nession_protocol::contracts::memory::v1::ServerMemorySearchResponsePayload, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot search Memory on the Server",
        ))
    }

    /// `nession_memory_retrieve` — tiered hot/curated retrieval and explicit cold fetch (#5894).
    async fn memory_retrieve(
        &self,
        _payload: nession_protocol::contracts::memory::v1::ServerMemoryRetrievePayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRetrieveResponsePayload,
        ToolError,
    > {
        Err(ToolError::unavailable(
            "this MCP host cannot retrieve Memory on the Server",
        ))
    }

    /// `nession_memory_curate` (stage) — stage a candidate curated record on an Agent (#5894).
    async fn memory_record_stage(
        &self,
        _payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordStagePayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload,
        ToolError,
    > {
        Err(ToolError::unavailable(
            "this MCP host cannot stage Memory records on the Server",
        ))
    }

    /// `nession_memory_curate` (promote) — promote a curated record to `main` on an Agent (#5894).
    async fn memory_record_promote(
        &self,
        _payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordPromotePayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload,
        ToolError,
    > {
        Err(ToolError::unavailable(
            "this MCP host cannot promote Memory records on the Server",
        ))
    }

    /// `nession_memory_curate` (resolve) — resolve a contested claim into `version + 1` (#5894).
    async fn memory_record_resolve(
        &self,
        _payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordResolvePayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload,
        ToolError,
    > {
        Err(ToolError::unavailable(
            "this MCP host cannot resolve contested Memory records on the Server",
        ))
    }

    /// `nession_memory_retract` — logically retract a curated record and hide from FTS5 (#5894).
    async fn memory_record_retract(
        &self,
        _payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordRetractPayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRecordRetractResponsePayload,
        ToolError,
    > {
        Err(ToolError::unavailable(
            "this MCP host cannot retract Memory records on the Server",
        ))
    }
}

/// One explicitly named Agent node's real Session state.
///
/// `agent_id` is always present by the time a backend sees it: the Tool schema
/// requires it and the registry rejects an empty value before dispatch. The
/// backend owns the remaining target check:
///
/// * Agent embedded accepts only its own id;
/// * Server embedded routes to that id through the canonical broker;
/// * Standalone routes through the configured Server, or through the explicit
///   direct-Agent backend when an operator configured one.
#[async_trait]
pub trait NodeBackend: Send + Sync {
    /// `nession_agent_list_sessions`.
    async fn list_sessions(&self, agent_id: &str) -> Result<SessionListOutput, ToolError>;

    /// Internal Agent creation primitive. Client-facing Session creation uses the cluster backend.
    ///
    /// `initial_metadata` is the optional creation-time work context (#4081)
    /// and `parent` the optional declared parent association (#4729). The Tool
    /// validates both before calling this seam; every adapter forwards the
    /// same values to the Agent that owns the create. An adapter that cannot
    /// receive the Agent's committed parent reports an explicit partial
    /// outcome instead of dropping it.
    async fn create_session(
        &self,
        agent_id: &str,
        name: &str,
        working_dir: Option<&str>,
        initial_metadata: Option<&SessionInitialMetadata>,
        parent: Option<&SessionRef>,
    ) -> Result<SessionCreatedOutput, ToolError>;

    /// `nession_agent_kill_session`.
    ///
    /// `expected_instance_id` is the caller-observed durable tmux incarnation
    /// (#4302), required on this AI-facing seam: every adapter forwards it to
    /// the Agent that owns the termination, which refuses a stale caller as a
    /// `conflict` without touching a same-name replacement. There is no
    /// name-only AI kill.
    async fn kill_session(
        &self,
        agent_id: &str,
        name: &str,
        expected_instance_id: &str,
    ) -> Result<SessionKillResponse, ToolError>;

    /// `nession_agent_mount` (Agent owner, #4930).
    async fn agent_image_mount(
        &self,
        _payload: nession_protocol::contracts::image::v1::ClientAgentImageMountPayload,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageMountResponse, ToolError> {
        Err(ToolError::unavailable(
            "this MCP host cannot mount images on the named Agent",
        ))
    }

    /// `nession_agent_unmount` (Agent owner, #4930).
    async fn agent_image_unmount(
        &self,
        _payload: nession_protocol::contracts::image::v1::ClientAgentImageUnmountPayload,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageUnmountResponse, ToolError> {
        Err(ToolError::unavailable(
            "this MCP host cannot unmount Agent-owned bindings on the named Agent",
        ))
    }

    /// `nession_agent_mounts` (Agent owner, read-only, #4930).
    async fn agent_image_mounts(
        &self,
        _agent_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageMountsResponse, ToolError> {
        Err(ToolError::unavailable(
            "this MCP host cannot list mounts on the named Agent",
        ))
    }

    /// `nession_agent_mounts` (operation status mode, read-only, #4930).
    async fn agent_image_operation(
        &self,
        _agent_id: &str,
        _operation_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageOperationResponse, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot query mount operation status on the named Agent",
        ))
    }

    /// `nession_agent_mount` (Session owner, #4930).
    async fn session_image_mount(
        &self,
        _agent_id: &str,
        _payload: nession_protocol::contracts::session::v1::ClientSessionImageMountPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageMountResponse, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot mount images for a Session on the named Agent",
        ))
    }

    /// `nession_agent_unmount` (Session owner, #4930).
    async fn session_image_unmount(
        &self,
        _agent_id: &str,
        _payload: nession_protocol::contracts::session::v1::ClientSessionImageUnmountPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageUnmountResponse, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot unmount Session bindings on the named Agent",
        ))
    }

    /// `nession_agent_mounts` (Session owner, read-only, #4930).
    async fn session_image_mounts(
        &self,
        _agent_id: &str,
        _payload: nession_protocol::contracts::session::v1::ClientSessionImageMountsPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageMountsResponse, ToolError>
    {
        Err(ToolError::unavailable(
            "this MCP host cannot list Session mounts on the named Agent",
        ))
    }

    /// `nession_agent_session_capture` (#4860).
    ///
    /// The Agent that owns the Session resolves the durable incarnation, reads
    /// the active pane and derives text/image from one snapshot. A host that
    /// cannot reach any Agent answers with an explicit refusal rather than a
    /// local tmux read.
    async fn capture_session(
        &self,
        _agent_id: &str,
        _request: SessionCapturePayload,
    ) -> Result<SessionCaptureResponse, ToolError> {
        Err(ToolError::unavailable(
            "this MCP host cannot capture a Session on the named Agent",
        ))
    }

    /// `nession_agent_session_input` (#4860).
    ///
    /// The Agent validates the batch and writes through the Session runtime
    /// under the ControlLease. The default refuses; a host never falls back to
    /// a local `send-keys` path.
    async fn input_session(
        &self,
        _agent_id: &str,
        _request: SessionInputPayload,
    ) -> Result<SessionInputResponse, ToolError> {
        Err(ToolError::unavailable(
            "this MCP host cannot type into a Session on the named Agent",
        ))
    }

    /// `nession_agent_get_session_metadata` (#4007).
    ///
    /// The reply is the Agent owner's typed metadata answer, including the
    /// durable instance identity and its stable refusal kinds.
    async fn get_session_metadata(
        &self,
        agent_id: &str,
        name: &str,
    ) -> Result<SessionMetadataResponse, ToolError>;

    /// `nession_agent_update_session_metadata` (#4007).
    ///
    /// The request carries the required incarnation and revision preconditions;
    /// the Agent, not this host, resolves the patch and applies the CAS.
    async fn update_session_metadata(
        &self,
        agent_id: &str,
        request: SessionMetadataPatchPayload,
    ) -> Result<SessionMetadataResponse, ToolError>;

    /// Execute one Extension-contributed Tool on the explicitly named Agent
    /// (`#3778`).
    ///
    /// The default is a truthful refusal: a host that cannot route a
    /// contribution (for example an Agent answering for somebody else) never
    /// silently executes it locally. The Server broker and the standalone
    /// routing backends override this with the canonical route.
    async fn call_extension_tool(
        &self,
        _agent_id: &str,
        _tool: &str,
        _arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        Err(ToolError::unavailable(
            "this MCP host cannot execute Extension-contributed Tools for the named Agent",
        ))
    }

    /// Execute one Extension-contributed Tool on the explicitly named Agent
    /// and preserve any native MCP content blocks returned alongside its
    /// structured reply (`#5521`).
    async fn call_extension_tool_reply(
        &self,
        agent_id: &str,
        tool: &str,
        arguments: Map<String, Value>,
    ) -> Result<crate::tool::ToolReply, ToolError> {
        Ok(crate::tool::ToolReply::from_value(
            self.call_extension_tool(agent_id, tool, arguments).await?,
        ))
    }
}

/// The cluster backend of a host that has no Server configured.
///
/// It exists so the Tool catalog does not shrink when a backend is temporarily
/// absent: a configured catalog stays stable and an offline backend answers
/// with a structured error. The common case is a standalone Agent.
pub struct UnavailableClusterBackend {
    reason: String,
}

impl UnavailableClusterBackend {
    /// Build one with the sentence every cluster call will report.
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

#[async_trait]
impl ClusterBackend for UnavailableClusterBackend {
    async fn list_agents(&self) -> Result<WebAgentsListResponse, ToolError> {
        Err(ToolError::unavailable(self.reason.clone()))
    }

    async fn list_sessions(
        &self,
        _agent_id: Option<&str>,
        _force: bool,
    ) -> Result<WebSessionsListResponse, ToolError> {
        Err(ToolError::unavailable(self.reason.clone()))
    }

    async fn project_list(&self) -> Result<ProjectListResponsePayload, ToolError> {
        Err(ToolError::unavailable(self.reason.clone()))
    }

    async fn project_get(
        &self,
        _payload: ProjectGetPayload,
    ) -> Result<ProjectGetResponsePayload, ToolError> {
        Err(ToolError::unavailable(self.reason.clone()))
    }

    async fn create_project_session(
        &self,
        _payload: ClientSessionCreatePayload,
    ) -> Result<ClientSessionCreateResponsePayload, ToolError> {
        Err(ToolError::unavailable(self.reason.clone()))
    }

    async fn env_list(&self) -> Result<ClientEnvListResponsePayload, ToolError> {
        Err(ToolError::unavailable(self.reason.clone()))
    }

    async fn env_get(
        &self,
        _payload: ClientEnvGetPayload,
    ) -> Result<ClientEnvGetResponsePayload, ToolError> {
        Err(ToolError::unavailable(self.reason.clone()))
    }

    async fn env_write(
        &self,
        _payload: ClientEnvWritePayload,
    ) -> Result<ClientEnvWriteResponsePayload, ToolError> {
        Err(ToolError::unavailable(self.reason.clone()))
    }

    async fn env_delete(
        &self,
        _payload: ClientEnvDeletePayload,
    ) -> Result<ClientEnvDeleteResponsePayload, ToolError> {
        Err(ToolError::unavailable(self.reason.clone()))
    }

    async fn session_env_binding_get(
        &self,
        _payload: ClientSessionEnvBindingGetPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
        Err(ToolError::unavailable(self.reason.clone()))
    }

    async fn session_env_binding_set(
        &self,
        _payload: ClientSessionEnvBindingSetPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
        Err(ToolError::unavailable(self.reason.clone()))
    }

    async fn session_env_binding_reapply(
        &self,
        _payload: ClientSessionEnvBindingReapplyPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
        Err(ToolError::unavailable(self.reason.clone()))
    }
}

/// The node backend of a deployment with no reachable Agent target.
///
/// Used by a standalone host that has neither a direct `[backend.agent]` nor a
/// Server to route through. The Agent tools remain in the catalog and each call
/// names what is missing rather than silently choosing the MCP host — which is
/// the one thing the requirement forbids.
pub struct UnavailableNodeBackend {
    reason: String,
}

impl UnavailableNodeBackend {
    /// Build one with the sentence every node call will report.
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

#[async_trait]
impl NodeBackend for UnavailableNodeBackend {
    async fn list_sessions(&self, _agent_id: &str) -> Result<SessionListOutput, ToolError> {
        Err(ToolError::unavailable(self.reason.clone()))
    }

    async fn create_session(
        &self,
        _agent_id: &str,
        _name: &str,
        _working_dir: Option<&str>,
        _initial_metadata: Option<&SessionInitialMetadata>,
        _parent: Option<&SessionRef>,
    ) -> Result<SessionCreatedOutput, ToolError> {
        Err(ToolError::unavailable(self.reason.clone()))
    }

    async fn kill_session(
        &self,
        _agent_id: &str,
        _name: &str,
        _expected_instance_id: &str,
    ) -> Result<SessionKillResponse, ToolError> {
        Err(ToolError::unavailable(self.reason.clone()))
    }

    async fn get_session_metadata(
        &self,
        _agent_id: &str,
        _name: &str,
    ) -> Result<SessionMetadataResponse, ToolError> {
        Err(ToolError::unavailable(self.reason.clone()))
    }

    async fn update_session_metadata(
        &self,
        _agent_id: &str,
        _request: SessionMetadataPatchPayload,
    ) -> Result<SessionMetadataResponse, ToolError> {
        Err(ToolError::unavailable(self.reason.clone()))
    }
}
