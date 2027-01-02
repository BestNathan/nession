//! The units this consumer speaks, one typed method each.
//!
//! A method here is three lines: name the wire, build the contract's request,
//! hand both to [`ClientConnection::request`]. That is the shape the whole
//! boundary exists to make possible — what it replaces spent thirty to ninety
//! lines per unit building an envelope by hand, sending it, reading one frame,
//! comparing the `id`, and then walking the reply with `.get(…)` chains.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message as WsMessage;

use nession_protocol::contracts::agent::v1::{
    AgentGetPayload, AgentGetReply, AgentListPayload, AgentListReply, AgentReenrollPayload,
    AgentReenrollReply, AgentRemovePayload, AgentRemovePreviewPayload, AgentRemovePreviewReply,
    AgentRemoveReply, AgentRenamePayload, AgentRenameReply, ClientAgentDeletePayload,
    ClientAgentDeleteResponsePayload,
};
use nession_protocol::contracts::client::v1::{AuthResponsePayload, ClientAuthPayload};
use nession_protocol::contracts::env::v1::{
    ClientEnvDeletePayload, ClientEnvDeleteResponsePayload, ClientEnvGetPayload,
    ClientEnvGetResponsePayload, ClientEnvListPayload, ClientEnvListResponsePayload,
    ClientEnvWritePayload, ClientEnvWriteResponsePayload,
};
use nession_protocol::contracts::mcp::v1::{
    McpSkillFetchPayload, McpSkillGetPayload, McpSkillPackageReply, McpToolCallPayload,
    McpToolCallReply, McpToolsListRequest, McpToolsListResponse,
};
use nession_protocol::contracts::project::v1::{
    ProjectGetPayload, ProjectGetResponsePayload, ProjectListPayload, ProjectListResponsePayload,
};
use nession_protocol::contracts::sandbox::v1::SandboxPolicy;
use nession_protocol::contracts::server::v1::{ServerInfoRequest, ServerInfoResponse};
use nession_protocol::contracts::session::v1::{
    ClientRelayBeginPayload, ClientSessionAttachPayload, ClientSessionAttachReply,
    ClientSessionCapturePayload, ClientSessionCapturePreviewPayload, ClientSessionCreatePayload,
    ClientSessionCreateResponsePayload, ClientSessionEnvBindingGetPayload,
    ClientSessionEnvBindingReapplyPayload, ClientSessionEnvBindingResponsePayload,
    ClientSessionEnvBindingSetPayload, ClientSessionInputPayload, ClientSessionKillPayload,
    ClientSessionKillResponsePayload, ServerSessionListPayload, ServerSessionListReply,
    SessionInitialMetadata, SessionMetadataResponse, SessionRef, WebSessionCaptureResponse,
    WebSessionInputResponse, WebSessionMetadataGetPayload, WebSessionMetadataPatchPayload,
};
use nession_protocol::Message;

use crate::connection::ClientConnection;
use crate::error::ClientError;
use crate::unit::{proto_msg, UnitRequest};
use crate::wire;

// ── Which reply answers which request ────────────────────────────────────────
//
// The declared pairing *is* the compile-time protection #1015 asks for: a
// renamed or removed reply type breaks this impl, and therefore breaks every
// method that returns it. Nothing else in the crate records it.

impl UnitRequest for ClientAuthPayload {
    type Reply = AuthResponsePayload;
}

impl UnitRequest for AgentListPayload {
    type Reply = AgentListReply;
}

impl UnitRequest for ServerSessionListPayload {
    type Reply = ServerSessionListReply;
}

impl UnitRequest for WebSessionMetadataGetPayload {
    type Reply = SessionMetadataResponse;
}

impl UnitRequest for WebSessionMetadataPatchPayload {
    type Reply = SessionMetadataResponse;
}

impl UnitRequest for ProjectListPayload {
    type Reply = ProjectListResponsePayload;
}

impl UnitRequest for ProjectGetPayload {
    type Reply = ProjectGetResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::project::v1::ProjectCreatePayload {
    type Reply = nession_protocol::contracts::project::v1::ProjectCreateResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::project::v1::ProjectUpdatePayload {
    type Reply = nession_protocol::contracts::project::v1::ProjectUpdateResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::project::v1::ProjectLocationCreatePayload {
    type Reply = nession_protocol::contracts::project::v1::ProjectLocationCreateResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::project::v1::ProjectLocationUpdatePayload {
    type Reply = nession_protocol::contracts::project::v1::ProjectLocationUpdateResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::project::v1::ProjectLocationObservePayload {
    type Reply = nession_protocol::contracts::project::v1::ProjectLocationObserveResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::work::v1::WorkListPayload {
    type Reply = nession_protocol::contracts::work::v1::WorkListResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::work::v1::WorkGetPayload {
    type Reply = nession_protocol::contracts::work::v1::WorkGetResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::work::v1::WorkCreatePayload {
    type Reply = nession_protocol::contracts::work::v1::WorkCreateResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::work::v1::WorkUpdatePayload {
    type Reply = nession_protocol::contracts::work::v1::WorkUpdateResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::work::v1::WorkBindingListPayload {
    type Reply = nession_protocol::contracts::work::v1::WorkBindingListResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::work::v1::WorkBindingCreatePayload {
    type Reply = nession_protocol::contracts::work::v1::WorkBindingCreateResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::work::v1::WorkBindingUpdatePayload {
    type Reply = nession_protocol::contracts::work::v1::WorkBindingUpdateResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::work::v1::WorkBindingDeletePayload {
    type Reply = nession_protocol::contracts::work::v1::WorkBindingDeleteResponsePayload;
}

impl UnitRequest for ClientEnvListPayload {
    type Reply = ClientEnvListResponsePayload;
}

impl UnitRequest for ClientEnvGetPayload {
    type Reply = ClientEnvGetResponsePayload;
}

impl UnitRequest for ClientEnvWritePayload {
    type Reply = ClientEnvWriteResponsePayload;
}

impl UnitRequest for ClientEnvDeletePayload {
    type Reply = ClientEnvDeleteResponsePayload;
}

impl UnitRequest for ClientSessionEnvBindingGetPayload {
    type Reply = ClientSessionEnvBindingResponsePayload;
}

impl UnitRequest for ClientSessionEnvBindingSetPayload {
    type Reply = ClientSessionEnvBindingResponsePayload;
}

impl UnitRequest for ClientSessionEnvBindingReapplyPayload {
    type Reply = ClientSessionEnvBindingResponsePayload;
}

impl UnitRequest for ClientSessionAttachPayload {
    type Reply = ClientSessionAttachReply;
}

impl UnitRequest for ClientSessionCreatePayload {
    type Reply = ClientSessionCreateResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::session::v2::ScopedSessionCreate {
    const VERSIONS: &'static [nession_protocol::ContractVersion] =
        &[nession_protocol::ContractVersion::V2];
    type Reply = ClientSessionCreateResponsePayload;
}

impl UnitRequest for ClientSessionKillPayload {
    type Reply = ClientSessionKillResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::image::v1::ImageLibraryListPayload {
    type Reply = nession_protocol::contracts::image::v1::ImageLibraryListResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::image::v1::ImageLibraryGetPayload {
    type Reply = nession_protocol::contracts::image::v1::ImageLibraryGetResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::image::v1::ImageListPayload {
    type Reply = nession_protocol::contracts::image::v1::ImageListResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::image::v1::ImageGetPayload {
    type Reply = nession_protocol::contracts::image::v1::ImageGetResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::image::v1::ImagePullResolvePayload {
    type Reply = nession_protocol::contracts::image::v1::ImagePullResolveResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::image::v1::ImagePullSubmitPayload {
    type Reply = nession_protocol::contracts::image::v1::ImagePullSubmitResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::image::v1::ImagePullGetPayload {
    type Reply = nession_protocol::contracts::image::v1::ImagePullGetResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::image::v1::ImagePullPolicyGetPayload {
    type Reply = nession_protocol::contracts::image::v1::ImagePullPolicyGetResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::image::v1::ClientAgentImageMountPayload {
    type Reply = nession_protocol::contracts::image::v1::AgentImageMountResponse;
}

impl UnitRequest for nession_protocol::contracts::image::v1::ClientAgentImageUnmountPayload {
    type Reply = nession_protocol::contracts::image::v1::AgentImageUnmountResponse;
}

impl UnitRequest for nession_protocol::contracts::image::v1::ClientAgentImageMountsPayload {
    type Reply = nession_protocol::contracts::image::v1::AgentImageMountsResponse;
}

impl UnitRequest for nession_protocol::contracts::image::v1::ClientAgentImageOperationPayload {
    type Reply = nession_protocol::contracts::image::v1::AgentImageOperationResponse;
}

impl UnitRequest for nession_protocol::contracts::session::v1::ClientSessionImageMountPayload {
    type Reply = nession_protocol::contracts::session::v1::SessionImageMountResponse;
}

impl UnitRequest for nession_protocol::contracts::session::v1::ClientSessionImageUnmountPayload {
    type Reply = nession_protocol::contracts::session::v1::SessionImageUnmountResponse;
}

impl UnitRequest for nession_protocol::contracts::session::v1::ClientSessionImageMountsPayload {
    type Reply = nession_protocol::contracts::session::v1::SessionImageMountsResponse;
}

impl UnitRequest for ClientSessionCapturePayload {
    type Reply = WebSessionCaptureResponse;
}

impl UnitRequest for ClientSessionInputPayload {
    type Reply = WebSessionInputResponse;
}

impl UnitRequest for ServerInfoRequest {
    type Reply = ServerInfoResponse;
}

impl UnitRequest for McpToolsListRequest {
    type Reply = McpToolsListResponse;
}

impl UnitRequest for McpToolCallPayload {
    type Reply = McpToolCallReply;
}

impl UnitRequest for McpSkillFetchPayload {
    type Reply = McpSkillPackageReply;
}

impl UnitRequest for McpSkillGetPayload {
    type Reply = McpSkillPackageReply;
}

/// Capture preview's replies are a union the contract does not declare: the
/// Server answers either the Agent's capture or one of its own `{ error }`
/// refusals. A typed `Reply` would have to invent a shape, so this one returns
/// the delivered payload whole — the same rule the unions above follow, stated
/// as `Value` because there is no union to name.
impl UnitRequest for ClientSessionCapturePreviewPayload {
    type Reply = serde_json::Value;
}

impl UnitRequest for AgentRenamePayload {
    type Reply = AgentRenameReply;
}

impl UnitRequest for ClientAgentDeletePayload {
    type Reply = ClientAgentDeleteResponsePayload;
}

impl UnitRequest for AgentGetPayload {
    type Reply = AgentGetReply;
}

impl UnitRequest for AgentRemovePreviewPayload {
    type Reply = AgentRemovePreviewReply;
}

impl UnitRequest for AgentRemovePayload {
    type Reply = AgentRemoveReply;
}

impl UnitRequest for AgentReenrollPayload {
    type Reply = AgentReenrollReply;
}

/// How long to wait for a session create.
///
/// **Longer than the Server's own bound on purpose.** The Server waits up to 30
/// seconds for the Agent and then answers *its* refusal; a client bound that
/// expires first turns "the agent is slow" into a transport timeout reported by
/// the wrong side, and tells the user nothing the Server was about to tell them.
/// Five seconds of headroom is for the round trip either side of that wait.
///
/// Not a field on `ClientConfig`: this is a property of what the unit does, not
/// a preference, and the default there is the one for units that answer promptly.
const SESSION_CREATE_TIMEOUT: Duration = Duration::from_secs(35);

/// How long a capture waits for the Server's relayed Agent answer.
///
/// The Server bounds its own relay at 15 seconds; the client's bound leaves
/// headroom so the Server's classified refusal, not a local transport timeout,
/// is the answer.
const SESSION_CAPTURE_TIMEOUT: Duration = Duration::from_secs(20);

/// How long a Server-relayed input batch waits, matching the create's rule:
/// longer than the Server's 30-second relay bound (#4860).
const SESSION_INPUT_TIMEOUT: Duration = Duration::from_secs(35);

/// How long `relay.begin` waits for the Server's positive receipt.
///
/// The Server dials the Agent and performs the attach itself before it answers
/// on the terminal lane, so there is nothing to read immediately. Its
/// `server.session.relay.ready` receipt is the positive confirmation; a refusal
/// frame or a closed socket is the negative one. **A timeout is not a
/// verdict** — an Agent that predates the subscription identity cannot produce
/// the receipt, and the Web client proceeds without proof in exactly that
/// case — so the caller continues instead of failing a working relay.
const RELAY_BEGIN_TIMEOUT: Duration = Duration::from_secs(15);

/// Options for [`ClientConnection::relay_begin_with_options`] (`#4695` Phase 2).
#[derive(Debug, Clone)]
pub struct RelayBeginOptions {
    pub cols: u16,
    pub rows: u16,
    pub size_known: Option<bool>,
    pub needs_bootstrap: Option<bool>,
    pub subscription_id: Option<String>,
    pub timeout: Duration,
    pub max_buffered_frames: usize,
    pub max_buffered_bytes: usize,
}

impl Default for RelayBeginOptions {
    fn default() -> Self {
        Self {
            cols: 80,
            rows: 24,
            size_known: Some(true),
            needs_bootstrap: Some(true),
            subscription_id: None,
            timeout: RELAY_BEGIN_TIMEOUT,
            max_buffered_frames: 256,
            max_buffered_bytes: 4 * 1024 * 1024,
        }
    }
}

/// Strict receipt outcome for [`ClientConnection::relay_begin_with_options`].
#[derive(Debug)]
pub enum RelayBeginReceiptOutcome {
    /// Positive `server.session.relay.ready` receipt correlated to this begin.
    Ready {
        buffered: Vec<String>,
        receipt_payload: serde_json::Value,
    },
    /// Explicit refusal from Server or Agent.
    Refused { message: String },
    /// No positive receipt arrived before timeout.
    Unconfirmed { buffered: Vec<String> },
    /// Pre-receipt buffer exceeded its configured frame or byte bound.
    BufferOverflow { frames: usize, bytes: usize },
}

/// What `server.session.relay.begin` established before it returned.
#[derive(Debug)]
pub enum RelayBeginOutcome {
    /// The Server's receipt named this begin request: the Agent accepted the
    /// relay attach and forwarding is live.
    Ready {
        /// Terminal frames the Server forwarded before the receipt. The caller
        /// must replay them, or the session's first output is lost.
        buffered: Vec<String>,
    },
    /// The Server or its Agent refused the relay. Carries the sender's own
    /// sentence.
    Refused { message: String },
    /// No receipt inside [`RELAY_BEGIN_TIMEOUT`] and no refusal: the begin was
    /// accepted, but the Agent cannot prove it (a pre-subscription-identity
    /// Agent). The caller proceeds as the Web client does.
    Unconfirmed {
        /// Terminal frames received while waiting; replay them.
        buffered: Vec<String>,
    },
}

/// Which transport an attach prefers.
///
/// A narrowing of the contract's `preferred_mode: String`, not a replacement:
/// the contract keeps it a string so a future mode does not need a contract
/// version, and this enum is what stops a consumer passing a mode the Server
/// will not recognise. The contract documents `"auto"` as resolved *by the
/// client* — it asks for `p2p` and falls back to `relay` — so `auto` is not a
/// value that ever reaches the wire, and it is not a variant here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachMode {
    P2p,
    Relay,
}

impl AttachMode {
    fn as_contract(self) -> &'static str {
        match self {
            Self::P2p => "p2p",
            Self::Relay => "relay",
        }
    }
}

impl ClientConnection {
    /// `server.env.list` — the Server's authoritative inventory (all sources).
    pub async fn env_list(&mut self) -> Result<ClientEnvListResponsePayload, ClientError> {
        self.request(proto_msg(wire::SERVER_ENV_LIST, ClientEnvListPayload {}))
            .await
    }

    /// `server.env.get` — read a named Server or Agent ENV file.
    pub async fn env_get(
        &mut self,
        payload: ClientEnvGetPayload,
    ) -> Result<ClientEnvGetResponsePayload, ClientError> {
        self.request(proto_msg(wire::SERVER_ENV_GET, payload)).await
    }

    /// `server.env.write` — create or replace through the canonical in-use gate.
    pub async fn env_write(
        &mut self,
        payload: ClientEnvWritePayload,
    ) -> Result<ClientEnvWriteResponsePayload, ClientError> {
        self.request(proto_msg(wire::SERVER_ENV_WRITE, payload))
            .await
    }

    /// `server.env.delete` — remove through the canonical in-use gate.
    pub async fn env_delete(
        &mut self,
        payload: ClientEnvDeletePayload,
    ) -> Result<ClientEnvDeleteResponsePayload, ClientError> {
        self.request(proto_msg(wire::SERVER_ENV_DELETE, payload))
            .await
    }

    /// `server.session.env.binding.get` — desired + observed binding state.
    ///
    /// The reply never carries ENV values: only profile identities, revisions,
    /// managed key names and the Agent's convergence status.
    pub async fn session_env_binding_get(
        &mut self,
        payload: ClientSessionEnvBindingGetPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ClientError> {
        self.request(proto_msg(wire::SERVER_SESSION_ENV_BINDING_GET, payload))
            .await
    }

    /// `server.session.env.binding.set` — replace the whole ordered selection.
    ///
    /// A present `expected_revision` is a durable compare-and-swap; a stale one
    /// is answered with a `revision_conflict` refusal and changes nothing.
    pub async fn session_env_binding_set(
        &mut self,
        payload: ClientSessionEnvBindingSetPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ClientError> {
        self.request(proto_msg(wire::SERVER_SESSION_ENV_BINDING_SET, payload))
            .await
    }

    /// `server.session.env.binding.reapply` — re-resolve the current profiles
    /// at a new revision without changing the selection.
    pub async fn session_env_binding_reapply(
        &mut self,
        payload: ClientSessionEnvBindingReapplyPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ClientError> {
        self.request(proto_msg(wire::SERVER_SESSION_ENV_BINDING_REAPPLY, payload))
            .await
    }

    /// `server.agent.list` — every agent the Server knows about, or its refusal.
    ///
    /// Returns the contract's union rather than mapping the refusal into an
    /// error, so the caller sees the Server's own `message` and decides what a
    /// refusal means for it.
    pub async fn list_agents(&mut self) -> Result<AgentListReply, ClientError> {
        self.request(proto_msg(wire::SERVER_AGENT_LIST, AgentListPayload {}))
            .await
    }

    /// `server.session.list` — sessions, optionally scoped to one agent.
    ///
    /// Always answers from the registry (`force: false`). Asking every online
    /// agent for its live sessions is slower and answers a staleness question
    /// no consumer of this boundary has asked. A consumer that *does* ask it
    /// uses [`Self::list_sessions_with_force`].
    pub async fn list_sessions(
        &mut self,
        agent_id: Option<&str>,
    ) -> Result<ServerSessionListReply, ClientError> {
        self.list_sessions_with_force(agent_id, false).await
    }

    /// `server.session.list` with the contract's `force` semantics.
    ///
    /// With `force: true` the Server first queries every online Agent for its
    /// live tmux state and rebuilds the registry, naming Agents that did not
    /// answer in `stale_agents`. This is still a Server query: the answer is
    /// the registry it rebuilt, not a direct Agent read.
    pub async fn list_sessions_with_force(
        &mut self,
        agent_id: Option<&str>,
        force: bool,
    ) -> Result<ServerSessionListReply, ClientError> {
        self.request(proto_msg(
            wire::SERVER_SESSION_LIST,
            ServerSessionListPayload {
                agent_id: agent_id.map(str::to_owned),
                force,
                observe_live: None,
            },
        ))
        .await
    }

    /// Observe one Agent without triggering durable reconciliation on the Server.
    pub async fn observe_sessions(
        &mut self,
        agent_id: &str,
    ) -> Result<ServerSessionListReply, ClientError> {
        self.request(proto_msg(
            wire::SERVER_SESSION_LIST,
            ServerSessionListPayload {
                agent_id: Some(agent_id.to_owned()),
                force: false,
                observe_live: Some(true),
            },
        ))
        .await
    }

    /// `server.session.metadata.get` — one Session's Agent-owned work context.
    ///
    /// The reply carries the durable `instance_id` alongside the record, so a
    /// caller can use it as the precondition of a later guarded update.
    pub async fn get_session_metadata(
        &mut self,
        session_id: &str,
    ) -> Result<SessionMetadataResponse, ClientError> {
        self.request(proto_msg(
            wire::SERVER_SESSION_METADATA_GET,
            WebSessionMetadataGetPayload {
                session_id: session_id.to_string(),
            },
        ))
        .await
    }

    /// `server.session.metadata.patch` — partial update with the required
    /// incarnation and revision preconditions (#4007).
    pub async fn patch_session_metadata(
        &mut self,
        payload: WebSessionMetadataPatchPayload,
    ) -> Result<SessionMetadataResponse, ClientError> {
        self.request(proto_msg(wire::SERVER_SESSION_METADATA_PATCH, payload))
            .await
    }

    /// `server.project.list` — every Project declaration the Server owns.
    ///
    /// The reply carries `error` separately from an empty `projects` list, so a
    /// failed read is never presented to a caller as "there are no Projects".
    pub async fn project_list(&mut self) -> Result<ProjectListResponsePayload, ClientError> {
        self.request(proto_msg(wire::SERVER_PROJECT_LIST, ProjectListPayload {}))
            .await
    }

    /// `server.project.get` — one Project declaration by identity.
    ///
    /// The reply is returned whole: `error_kind` distinguishes an unknown
    /// Project from an unavailable read, and the Server's own sentence is the
    /// useful thing to hand on.
    pub async fn project_get(
        &mut self,
        payload: ProjectGetPayload,
    ) -> Result<ProjectGetResponsePayload, ClientError> {
        self.request(proto_msg(wire::SERVER_PROJECT_GET, payload))
            .await
    }

    /// `server.project.create` — create a new Project declaration (#5820).
    pub async fn project_create(
        &mut self,
        payload: nession_protocol::contracts::project::v1::ProjectCreatePayload,
    ) -> Result<nession_protocol::contracts::project::v1::ProjectCreateResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_PROJECT_CREATE, payload))
            .await
    }

    /// `server.project.update` — update or partially patch a Project declaration (#5820).
    pub async fn project_update(
        &mut self,
        payload: nession_protocol::contracts::project::v1::ProjectUpdatePayload,
    ) -> Result<nession_protocol::contracts::project::v1::ProjectUpdateResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_PROJECT_UPDATE, payload))
            .await
    }

    /// `server.project.location.create` — create a unified Project Location (#5820).
    pub async fn project_location_create(
        &mut self,
        payload: nession_protocol::contracts::project::v1::ProjectLocationCreatePayload,
    ) -> Result<
        nession_protocol::contracts::project::v1::ProjectLocationCreateResponsePayload,
        ClientError,
    > {
        self.request(proto_msg(wire::SERVER_PROJECT_LOCATION_CREATE, payload))
            .await
    }

    /// `server.project.location.update` — update a unified Project Location (#5820).
    pub async fn project_location_update(
        &mut self,
        payload: nession_protocol::contracts::project::v1::ProjectLocationUpdatePayload,
    ) -> Result<
        nession_protocol::contracts::project::v1::ProjectLocationUpdateResponsePayload,
        ClientError,
    > {
        self.request(proto_msg(wire::SERVER_PROJECT_LOCATION_UPDATE, payload))
            .await
    }

    /// `server.project.location.observe` — live observation for a unified Project Location (#5820).
    pub async fn project_location_observe(
        &mut self,
        payload: nession_protocol::contracts::project::v1::ProjectLocationObservePayload,
    ) -> Result<
        nession_protocol::contracts::project::v1::ProjectLocationObserveResponsePayload,
        ClientError,
    > {
        self.request(proto_msg(wire::SERVER_PROJECT_LOCATION_OBSERVE, payload))
            .await
    }

    /// `server.work.list` — list Nession-owned Native Works (#5879).
    pub async fn work_list(
        &mut self,
        payload: nession_protocol::contracts::work::v1::WorkListPayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkListResponsePayload, ClientError> {
        self.request(proto_msg(wire::SERVER_WORK_LIST, payload))
            .await
    }

    /// `server.work.get` — read one Nession-owned Native Work (#5879).
    pub async fn work_get(
        &mut self,
        payload: nession_protocol::contracts::work::v1::WorkGetPayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkGetResponsePayload, ClientError> {
        self.request(proto_msg(wire::SERVER_WORK_GET, payload))
            .await
    }

    /// `server.work.create` — create one Nession-owned Native Work (#5879).
    pub async fn work_create(
        &mut self,
        payload: nession_protocol::contracts::work::v1::WorkCreatePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkCreateResponsePayload, ClientError> {
        self.request(proto_msg(wire::SERVER_WORK_CREATE, payload))
            .await
    }

    /// `server.work.update` — update one Nession-owned Native Work (#5879).
    pub async fn work_update(
        &mut self,
        payload: nession_protocol::contracts::work::v1::WorkUpdatePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkUpdateResponsePayload, ClientError> {
        self.request(proto_msg(wire::SERVER_WORK_UPDATE, payload))
            .await
    }

    /// `server.work.binding.list` — list pure-reference Work-Session bindings (#5879).
    pub async fn work_binding_list(
        &mut self,
        payload: nession_protocol::contracts::work::v1::WorkBindingListPayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkBindingListResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_WORK_BINDING_LIST, payload))
            .await
    }

    /// `server.work.binding.create` — bind a WorkRef to a Smart Session incarnation (#5879).
    pub async fn work_binding_create(
        &mut self,
        payload: nession_protocol::contracts::work::v1::WorkBindingCreatePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkBindingCreateResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_WORK_BINDING_CREATE, payload))
            .await
    }

    /// `server.work.binding.update` — update a Work-Session binding (#5879).
    pub async fn work_binding_update(
        &mut self,
        payload: nession_protocol::contracts::work::v1::WorkBindingUpdatePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkBindingUpdateResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_WORK_BINDING_UPDATE, payload))
            .await
    }

    /// `server.work.binding.delete` — unbind a Work-Session binding (#5879).
    pub async fn work_binding_delete(
        &mut self,
        payload: nession_protocol::contracts::work::v1::WorkBindingDeletePayload,
    ) -> Result<nession_protocol::contracts::work::v1::WorkBindingDeleteResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_WORK_BINDING_DELETE, payload))
            .await
    }

    /// `server.session.attach` — ask the Server how to reach a session.
    ///
    /// Returns the **contract's** reply, not a narrowed copy, and that is
    /// deliberate: the success arm carries `addresses: Vec<ProbedAddress>`
    /// alongside the legacy single `agent_address`, and the consumer this
    /// replaces read only the legacy field — which is what made it unable to
    /// reach an agent advertised solely over TLS. Collapsing the reply here
    /// would put that limitation in the shared boundary, where every future
    /// consumer inherits it.
    ///
    /// The refusal is the union's other arm, for the same reason as
    /// [`Self::list_agents`]: a delivered answer is not a transport failure,
    /// and the Server's sentence is the thing worth handing on.
    pub async fn request_attach(
        &mut self,
        session_id: &str,
        mode: AttachMode,
    ) -> Result<ClientSessionAttachReply, ClientError> {
        self.request(proto_msg(
            wire::SERVER_SESSION_ATTACH,
            ClientSessionAttachPayload {
                session_id: session_id.to_string(),
                preferred_mode: mode.as_contract().to_string(),
                env_snapshots: Vec::new(),
                relay_url: None,
            },
        ))
        .await
    }

    /// `server.session.relay.begin` — start relay forwarding.
    ///
    /// Phase 2 of a relay attach. Phase 1 (`request_attach` with
    /// [`AttachMode::Relay`]) only names the route; the Server dials the Agent
    /// and attaches on it after this frame. **Success has no reply of its own**
    /// — the Server enters forwarding — so the only positive evidence is the
    /// `server.session.relay.ready` receipt, and the only negative evidence is
    /// an error frame or the connection closing. Both are observed here; any
    /// terminal frame that arrives first is returned for replay rather than
    /// dropped.
    ///
    /// The Server performs the Agent attach itself, so a caller must **not**
    /// also send `agent.attach` on this socket: that would attach the same
    /// client twice.
    pub async fn relay_begin(
        &mut self,
        session_id: &str,
        cols: u16,
        rows: u16,
        size_known: Option<bool>,
    ) -> Result<RelayBeginOutcome, ClientError> {
        let outcome = self
            .relay_begin_with_options(
                session_id,
                RelayBeginOptions {
                    cols,
                    rows,
                    size_known,
                    needs_bootstrap: None,
                    subscription_id: None,
                    timeout: RELAY_BEGIN_TIMEOUT,
                    max_buffered_frames: usize::MAX,
                    max_buffered_bytes: usize::MAX,
                },
            )
            .await?;
        Ok(match outcome {
            RelayBeginReceiptOutcome::Ready { buffered, .. } => {
                RelayBeginOutcome::Ready { buffered }
            }
            RelayBeginReceiptOutcome::Refused { message } => RelayBeginOutcome::Refused { message },
            RelayBeginReceiptOutcome::Unconfirmed { buffered } => {
                RelayBeginOutcome::Unconfirmed { buffered }
            }
            RelayBeginReceiptOutcome::BufferOverflow { .. } => RelayBeginOutcome::Unconfirmed {
                buffered: Vec::new(),
            },
        })
    }

    /// `server.session.relay.begin` with explicit options, bounded pre-receipt
    /// buffering, and full `server.session.relay.ready` receipt payload (`#4695`).
    pub async fn relay_begin_with_options(
        &mut self,
        session_id: &str,
        options: RelayBeginOptions,
    ) -> Result<RelayBeginReceiptOutcome, ClientError> {
        let wire_name = wire::SERVER_SESSION_RELAY_BEGIN;
        let request = proto_msg(
            wire::SERVER_SESSION_RELAY_BEGIN,
            ClientRelayBeginPayload {
                session_id: session_id.to_string(),
                relay_url: None,
                cols: options.cols,
                rows: options.rows,
                needs_bootstrap: options.needs_bootstrap,
                size_known: options.size_known,
                subscription_id: options.subscription_id,
                confirm_retirement: None,
            },
        );
        let request_id = request.id.clone();
        let encoded = serde_json::to_string(&request).map_err(|source| ClientError::Frame {
            wire: wire_name.to_string(),
            source,
        })?;
        self.ws
            .send(WsMessage::Text(encoded))
            .await
            .map_err(|source| ClientError::Send {
                wire: wire_name.to_string(),
                source,
            })?;

        let deadline = tokio::time::Instant::now() + options.timeout;
        let mut buffered: Vec<String> = Vec::new();
        let mut buffered_bytes: usize = 0;

        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Ok(RelayBeginReceiptOutcome::Unconfirmed { buffered });
            }
            let frame = match tokio::time::timeout(remaining, self.ws.next()).await {
                Err(_) => return Ok(RelayBeginReceiptOutcome::Unconfirmed { buffered }),
                Ok(None) => {
                    return Err(ClientError::Closed {
                        wire: wire_name.to_string(),
                    })
                }
                Ok(Some(Err(source))) => {
                    return Err(ClientError::Transport {
                        wire: wire_name.to_string(),
                        source,
                    })
                }
                Ok(Some(Ok(frame))) => frame,
            };
            let text = match frame {
                WsMessage::Text(text) => text,
                WsMessage::Close(_) => {
                    return Err(ClientError::Closed {
                        wire: wire_name.to_string(),
                    })
                }
                _ => continue,
            };
            let envelope: Message<serde_json::Value> =
                serde_json::from_str(&text).map_err(|source| ClientError::Frame {
                    wire: wire_name.to_string(),
                    source,
                })?;
            match envelope.msg_type.as_str() {
                wire::SERVER_SESSION_RELAY_READY => {
                    let ours = envelope
                        .payload
                        .get("relay_request_id")
                        .and_then(|value| value.as_str())
                        == Some(request_id.as_str());
                    if ours {
                        return Ok(RelayBeginReceiptOutcome::Ready {
                            buffered,
                            receipt_payload: envelope.payload,
                        });
                    }
                    if buffered.len() >= options.max_buffered_frames
                        || buffered_bytes + text.len() > options.max_buffered_bytes
                    {
                        return Ok(RelayBeginReceiptOutcome::BufferOverflow {
                            frames: buffered.len(),
                            bytes: buffered_bytes,
                        });
                    }
                    buffered_bytes += text.len();
                    buffered.push(text);
                }
                "error" => {
                    let message = envelope
                        .payload
                        .get("message")
                        .and_then(|value| value.as_str())
                        .unwrap_or("the relay failed")
                        .to_string();
                    return Ok(RelayBeginReceiptOutcome::Refused { message });
                }
                wire::SERVER_SESSION_RELAY_BEGIN => {
                    if envelope.payload.get("status").and_then(|v| v.as_str()) == Some("error") {
                        let message = envelope
                            .payload
                            .get("message")
                            .and_then(|value| value.as_str())
                            .unwrap_or("the relay was refused")
                            .to_string();
                        return Ok(RelayBeginReceiptOutcome::Refused { message });
                    }
                    if buffered.len() >= options.max_buffered_frames
                        || buffered_bytes + text.len() > options.max_buffered_bytes
                    {
                        return Ok(RelayBeginReceiptOutcome::BufferOverflow {
                            frames: buffered.len(),
                            bytes: buffered_bytes,
                        });
                    }
                    buffered_bytes += text.len();
                    buffered.push(text);
                }
                _ => {
                    if buffered.len() >= options.max_buffered_frames
                        || buffered_bytes + text.len() > options.max_buffered_bytes
                    {
                        return Ok(RelayBeginReceiptOutcome::BufferOverflow {
                            frames: buffered.len(),
                            bytes: buffered_bytes,
                        });
                    }
                    buffered_bytes += text.len();
                    buffered.push(text);
                }
            }
        }
    }

    /// `server.session.create` — create a session on one agent.
    ///
    /// The Server resolves the agent, checks it is online, forwards the create,
    /// registers the session, and answers. That resolution is the whole reason
    /// this goes through the Server rather than to the agent: the consumer this
    /// replaces asked for the agent list on one connection, **closed it**, and
    /// then dialled the agent directly on another — the authenticate →
    /// authorize → resolve → route path the Server exists to be, run at home.
    ///
    /// No size, and no `env_files`. Neither is an oversight.
    ///
    /// **The size is not on this wire.** The Agent creates every session at a
    /// fixed starting size and lets the first attach resize it
    /// (`TmuxManager::create_session` takes the parameters and ignores them, by
    /// the sizing decision of 2026-08-15). A `width` on this payload would
    /// therefore be a field nothing honours — the same defect stage 4 of #1013
    /// exists to remove from `ClientAuthPayload`. Measured end to end before
    /// writing this: a session created at `--width 111` came up at 200, which is
    /// `SESSION_WIDTH`, on both the direct-agent path this replaced and this one.
    ///
    /// `env_files` *is* on the wire and the Server reads it, but nothing on this
    /// side of the boundary sources env files yet, and a parameter no caller
    /// passes is a guess about a shape. Adding it later is a signature change
    /// with exactly one caller to update.
    pub async fn create_session(
        &mut self,
        agent_id: &str,
        name: &str,
        sandbox: Option<SandboxPolicy>,
    ) -> Result<ClientSessionCreateResponsePayload, ClientError> {
        self.create_session_in(agent_id, name, None, sandbox, None, None)
            .await
    }

    /// `server.session.create` with an explicit initial working directory and
    /// optional initial Session Metadata (#4081).
    ///
    /// The Server passes `working_dir` to the target Agent on the same
    /// canonical create route; an MCP caller that names a directory must not
    /// silently lose it (`#3264`). The Sandbox policy is an explicit parameter
    /// of the same call (`#2681`): Nession MCP Tools do not expose it, so they
    /// pass `None` and the Server's create path applies its default. The
    /// initial metadata is the creation-time work context the Agent commits
    /// with the create; absent preserves the pre-#4081 request.
    pub async fn create_session_in(
        &mut self,
        agent_id: &str,
        name: &str,
        working_dir: Option<&str>,
        sandbox: Option<SandboxPolicy>,
        initial_metadata: Option<SessionInitialMetadata>,
        parent: Option<SessionRef>,
    ) -> Result<ClientSessionCreateResponsePayload, ClientError> {
        self.create_session_payload(ClientSessionCreatePayload {
            attempt_id: None,
            scope: None,
            agent_id: agent_id.to_string(),
            name: name.to_string(),
            working_dir: working_dir.map(str::to_owned),
            env_files: Vec::new(),
            env_selection_mode: None,
            sandbox,
            project_id: None,
            managed: None,
            initial_metadata,
            parent,
            location_id: None,
            checkout: None,
        })
        .await
    }

    /// `server.session.create` with the whole typed request.
    ///
    /// A Project-context create needs the request's Project, Environment
    /// selection and Managed target, so the caller owns the payload. Keeping
    /// this single method means every field the Server reads is the contract's
    /// field, not a hand-built JSON object that can silently omit one.
    pub async fn create_session_payload(
        &mut self,
        payload: ClientSessionCreatePayload,
    ) -> Result<ClientSessionCreateResponsePayload, ClientError> {
        if payload.scope.is_some() {
            let request =
                nession_protocol::contracts::session::v2::ScopedSessionCreate::try_from(payload)
                    .map_err(ClientError::InvalidRequest)?;
            return self
                .request_within(
                    proto_msg(wire::SERVER_SESSION_CREATE, request),
                    SESSION_CREATE_TIMEOUT,
                )
                .await;
        }
        self.request_within(
            proto_msg(wire::SERVER_SESSION_CREATE, payload),
            SESSION_CREATE_TIMEOUT,
        )
        .await
    }

    /// `server.session.kill` — kill one session.
    ///
    /// The Server answers `success: false` with its own reason for every case it
    /// can name — an unknown session, a session on an offline agent — so the
    /// reply is returned whole rather than mapped into an error here, the same
    /// way the list and attach replies are.
    ///
    /// `expected_instance_id` is the caller-observed incarnation precondition
    /// (#4302): `Some` binds the kill to that durable tmux instance through the
    /// Server's canonical Agent route; `None` is the legacy name-addressed kill.
    /// A guarded refusal carries its classification in the reply's `error_kind`.
    pub async fn kill_session(
        &mut self,
        session_id: &str,
        expected_instance_id: Option<&str>,
    ) -> Result<ClientSessionKillResponsePayload, ClientError> {
        self.request(proto_msg(
            wire::SERVER_SESSION_KILL,
            ClientSessionKillPayload {
                session_id: session_id.to_string(),
                expected_instance_id: expected_instance_id.map(str::to_owned),
            },
        ))
        .await
    }

    /// `server.info` — version, uptime, counts and the Server's manifest.
    pub async fn get_server_info(&mut self) -> Result<ServerInfoResponse, ClientError> {
        self.request(proto_msg(wire::SERVER_INFO, ServerInfoRequest {}))
            .await
    }

    /// `server.session.capture` — one Session's Agent-owned snapshot (#4860).
    ///
    /// The Server authorizes the Session target and relays the typed request to
    /// the owning Agent; its reply is the Agent's snapshot, including the PNG
    /// bytes on the Protocol wire.
    pub async fn capture_session(
        &mut self,
        payload: ClientSessionCapturePayload,
    ) -> Result<WebSessionCaptureResponse, ClientError> {
        self.request_within(
            proto_msg(wire::SERVER_SESSION_CAPTURE, payload),
            SESSION_CAPTURE_TIMEOUT,
        )
        .await
    }

    /// `server.session.input` — one validated literal input batch (#4860).
    ///
    /// The Server authorizes the Session target and relays the typed batch to
    /// the Agent that owns the Session writer.
    pub async fn input_session(
        &mut self,
        payload: ClientSessionInputPayload,
    ) -> Result<WebSessionInputResponse, ClientError> {
        self.request_within(
            proto_msg(wire::SERVER_SESSION_INPUT, payload),
            SESSION_INPUT_TIMEOUT,
        )
        .await
    }

    /// `server.session.capture-preview` — read-only scrollback capture.
    ///
    /// The reply is returned whole because its two arms are not one declared
    /// contract (see the [`UnitRequest`] impl).
    pub async fn capture_session_preview(
        &mut self,
        session_id: &str,
        lines: u32,
    ) -> Result<serde_json::Value, ClientError> {
        self.request(proto_msg(
            wire::SERVER_SESSION_CAPTURE_PREVIEW,
            ClientSessionCapturePreviewPayload {
                session_id: session_id.to_string(),
                lines,
            },
        ))
        .await
    }

    /// `server.agent.rename` — set or clear an Agent display name.
    pub async fn rename_agent(
        &mut self,
        agent_id: &str,
        display_name: Option<&str>,
    ) -> Result<AgentRenameReply, ClientError> {
        self.request(proto_msg(
            wire::SERVER_AGENT_RENAME,
            AgentRenamePayload {
                agent_id: agent_id.to_string(),
                display_name: display_name.map(str::to_owned),
            },
        ))
        .await
    }

    /// `server.agent.delete` — legacy endpoint (fail-closed disabled in #5660).
    pub async fn delete_agent(
        &mut self,
        agent_id: &str,
    ) -> Result<ClientAgentDeleteResponsePayload, ClientError> {
        self.request(proto_msg(
            wire::SERVER_AGENT_DELETE,
            ClientAgentDeletePayload {
                agent_id: agent_id.to_string(),
            },
        ))
        .await
    }

    /// `server.agent.get` — read one Agent record or durable tombstone (#5660).
    pub async fn get_agent(
        &mut self,
        agent_id: &str,
    ) -> Result<nession_protocol::contracts::agent::v1::AgentGetReply, ClientError> {
        self.request(proto_msg(
            wire::SERVER_AGENT_GET,
            nession_protocol::contracts::agent::v1::AgentGetPayload {
                agent_id: agent_id.to_string(),
            },
        ))
        .await
    }

    /// `server.agent.remove.preview` — inspect blockers and permitted action (#5660).
    pub async fn preview_remove_agent(
        &mut self,
        agent_id: &str,
    ) -> Result<nession_protocol::contracts::agent::v1::AgentRemovePreviewReply, ClientError> {
        self.request(proto_msg(
            wire::SERVER_AGENT_REMOVE_PREVIEW,
            nession_protocol::contracts::agent::v1::AgentRemovePreviewPayload {
                agent_id: agent_id.to_string(),
            },
        ))
        .await
    }

    /// `server.agent.remove` — CAS-guarded non-cascading registry removal (#5660).
    pub async fn remove_agent(
        &mut self,
        agent_id: &str,
        expected_revision: u64,
        expected_connectivity_generation: u64,
        idempotency_key: &str,
    ) -> Result<nession_protocol::contracts::agent::v1::AgentRemoveReply, ClientError> {
        self.request(proto_msg(
            wire::SERVER_AGENT_REMOVE,
            nession_protocol::contracts::agent::v1::AgentRemovePayload {
                agent_id: agent_id.to_string(),
                expected_revision,
                expected_connectivity_generation,
                idempotency_key: idempotency_key.to_string(),
            },
        ))
        .await
    }

    /// `server.agent.reenroll` — explicitly authorize a tombstoned Agent to re-register (#5660).
    pub async fn reenroll_agent(
        &mut self,
        agent_id: &str,
    ) -> Result<nession_protocol::contracts::agent::v1::AgentReenrollReply, ClientError> {
        self.request(proto_msg(
            wire::SERVER_AGENT_REENROLL,
            nession_protocol::contracts::agent::v1::AgentReenrollPayload {
                agent_id: agent_id.to_string(),
            },
        ))
        .await
    }

    /// `server.mcp.tools.list` — the Server's validated Extension contribution
    /// manifest (`#3778`).
    pub async fn list_mcp_tools(&mut self) -> Result<McpToolsListResponse, ClientError> {
        self.request(proto_msg(
            wire::SERVER_MCP_TOOLS_LIST,
            McpToolsListRequest {},
        ))
        .await
    }

    /// `server.mcp.skill.get` — one exact verified Skill package from the
    /// Server's store, identified by its announced identity and digest
    /// (`#4768`).
    pub async fn get_mcp_skill(
        &mut self,
        owner_id: &str,
        root_name: &str,
        owner_version: &str,
        content_digest: &str,
    ) -> Result<McpSkillPackageReply, ClientError> {
        self.request(proto_msg(
            wire::SERVER_MCP_SKILL_GET,
            McpSkillGetPayload {
                owner_id: owner_id.to_string(),
                root_name: root_name.to_string(),
                owner_version: owner_version.to_string(),
                content_digest: content_digest.to_string(),
            },
        ))
        .await
    }

    /// `agent.mcp.skill.fetch` — the same package requested from its owning
    /// Agent over a direct Agent connection (`#4768`).
    pub async fn fetch_mcp_skill(
        &mut self,
        agent_id: &str,
        owner_id: &str,
        root_name: &str,
        owner_version: &str,
        content_digest: &str,
    ) -> Result<McpSkillPackageReply, ClientError> {
        self.request(proto_msg(
            wire::AGENT_MCP_SKILL_FETCH,
            McpSkillFetchPayload {
                agent_id: agent_id.to_string(),
                owner_id: owner_id.to_string(),
                root_name: root_name.to_string(),
                owner_version: owner_version.to_string(),
                content_digest: content_digest.to_string(),
            },
        ))
        .await
    }

    /// `server.mcp.tool.call` — route one contributed Tool call to the Agent
    /// the caller explicitly names (`#3778`).
    pub async fn call_mcp_tool(
        &mut self,
        agent_id: &str,
        tool: &str,
        arguments: serde_json::Value,
    ) -> Result<McpToolCallReply, ClientError> {
        self.request(proto_msg(
            wire::SERVER_MCP_TOOL_CALL,
            McpToolCallPayload {
                agent_id: agent_id.to_string(),
                tool: tool.to_string(),
                contract: None,
                arguments,
            },
        ))
        .await
    }

    /// `server.image.library.list` — list images in the canonical Server Catalog Library (#3799, #5791).
    pub async fn list_image_library(
        &mut self,
        payload: nession_protocol::contracts::image::v1::ImageLibraryListPayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImageLibraryListResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_IMAGE_LIBRARY_LIST, payload))
            .await
    }

    /// `server.image.library.get` — inspect one image in the canonical Server Catalog Library (#5791).
    pub async fn get_image_library(
        &mut self,
        payload: nession_protocol::contracts::image::v1::ImageLibraryGetPayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImageLibraryGetResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_IMAGE_LIBRARY_GET, payload))
            .await
    }

    /// Legacy `server.image.list` (superseded by `list_image_library`, #5791).
    /// Retained only for historical backward compatibility.
    pub async fn list_images(
        &mut self,
        payload: nession_protocol::contracts::image::v1::ImageListPayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImageListResponsePayload, ClientError> {
        self.request(proto_msg(wire::SERVER_IMAGE_LIST, payload))
            .await
    }

    /// Legacy `server.image.get` (superseded by `get_image_library`, #5791).
    /// Retained only for historical backward compatibility.
    pub async fn get_image(
        &mut self,
        payload: nession_protocol::contracts::image::v1::ImageGetPayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImageGetResponsePayload, ClientError> {
        self.request(proto_msg(wire::SERVER_IMAGE_GET, payload))
            .await
    }

    /// `server.image.pull.resolve` — resolve an OCI reference on the Server (#4930).
    pub async fn resolve_image_pull(
        &mut self,
        payload: nession_protocol::contracts::image::v1::ImagePullResolvePayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullResolveResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_IMAGE_PULL_RESOLVE, payload))
            .await
    }

    /// `server.image.pull.submit` — submit an OCI registry pull on the Server (#4930).
    pub async fn submit_image_pull(
        &mut self,
        payload: nession_protocol::contracts::image::v1::ImagePullSubmitPayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullSubmitResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_IMAGE_PULL_SUBMIT, payload))
            .await
    }

    /// `server.image.pull.get` — query an OCI pull operation status (#4930).
    pub async fn get_image_pull(
        &mut self,
        operation_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullGetResponsePayload, ClientError>
    {
        self.request(proto_msg(
            wire::SERVER_IMAGE_PULL_GET,
            nession_protocol::contracts::image::v1::ImagePullGetPayload {
                operation_id: operation_id.to_string(),
            },
        ))
        .await
    }

    /// `server.image.pull.policy.get` — read the Server's redacted effective
    /// OCI pull policy (#5790).
    pub async fn get_image_pull_policy(
        &mut self,
    ) -> Result<
        nession_protocol::contracts::image::v1::ImagePullPolicyGetResponsePayload,
        ClientError,
    > {
        self.request(proto_msg(
            wire::SERVER_IMAGE_PULL_POLICY_GET,
            nession_protocol::contracts::image::v1::ImagePullPolicyGetPayload {},
        ))
        .await
    }

    /// `server.agent.image.mount` — mount an image into an Agent's shared pool (#4930).
    pub async fn agent_image_mount(
        &mut self,
        payload: nession_protocol::contracts::image::v1::ClientAgentImageMountPayload,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageMountResponse, ClientError> {
        self.request(proto_msg(wire::SERVER_AGENT_IMAGE_MOUNT, payload))
            .await
    }

    /// `server.agent.image.unmount` — release an Agent-owned mount binding (#4930).
    pub async fn agent_image_unmount(
        &mut self,
        payload: nession_protocol::contracts::image::v1::ClientAgentImageUnmountPayload,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageUnmountResponse, ClientError>
    {
        self.request(proto_msg(wire::SERVER_AGENT_IMAGE_UNMOUNT, payload))
            .await
    }

    /// `server.agent.image.mounts` — read-only Agent mount pool observation (#4930).
    pub async fn agent_image_mounts(
        &mut self,
        agent_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageMountsResponse, ClientError> {
        self.request(proto_msg(
            wire::SERVER_AGENT_IMAGE_MOUNTS,
            nession_protocol::contracts::image::v1::ClientAgentImageMountsPayload {
                agent_id: agent_id.to_string(),
            },
        ))
        .await
    }

    /// `server.agent.image.operation` — read-only mount operation lookup (#4930).
    pub async fn agent_image_operation(
        &mut self,
        agent_id: &str,
        operation_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageOperationResponse, ClientError>
    {
        self.request(proto_msg(
            wire::SERVER_AGENT_IMAGE_OPERATION,
            nession_protocol::contracts::image::v1::ClientAgentImageOperationPayload {
                agent_id: agent_id.to_string(),
                operation_id: operation_id.to_string(),
            },
        ))
        .await
    }

    /// `server.session.image.mount` — mount an image for an exact Session incarnation (#4930).
    pub async fn session_image_mount(
        &mut self,
        payload: nession_protocol::contracts::session::v1::ClientSessionImageMountPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageMountResponse, ClientError>
    {
        self.request(proto_msg(wire::SERVER_SESSION_IMAGE_MOUNT, payload))
            .await
    }

    /// `server.session.image.unmount` — release a Session-owned mount binding (#4930).
    pub async fn session_image_unmount(
        &mut self,
        payload: nession_protocol::contracts::session::v1::ClientSessionImageUnmountPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageUnmountResponse, ClientError>
    {
        self.request(proto_msg(wire::SERVER_SESSION_IMAGE_UNMOUNT, payload))
            .await
    }

    /// `server.session.image.mounts` — read-only Session mount observation (#4930).
    pub async fn session_image_mounts(
        &mut self,
        payload: nession_protocol::contracts::session::v1::ClientSessionImageMountsPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageMountsResponse, ClientError>
    {
        self.request(proto_msg(wire::SERVER_SESSION_IMAGE_MOUNTS, payload))
            .await
    }

    /// `server.timer.create` — create a Server-owned Timer definition (#3807).
    pub async fn timer_create(
        &mut self,
        payload: nession_protocol::contracts::timer::v1::TimerCreatePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_TIMER_CREATE, payload))
            .await
    }

    /// `server.timer.get` — read one Timer definition and its assignment (#3807).
    pub async fn timer_get(
        &mut self,
        payload: nession_protocol::contracts::timer::v1::TimerGetPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerGetResponsePayload, ClientError> {
        self.request(proto_msg(wire::SERVER_TIMER_GET, payload))
            .await
    }

    /// `server.timer.list` — list Server-owned Timers (#3807).
    pub async fn timer_list(
        &mut self,
        payload: nession_protocol::contracts::timer::v1::TimerListPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerListResponsePayload, ClientError> {
        self.request(proto_msg(wire::SERVER_TIMER_LIST, payload))
            .await
    }

    /// `server.timer.update` — CAS update a Timer definition (#3807).
    pub async fn timer_update(
        &mut self,
        payload: nession_protocol::contracts::timer::v1::TimerUpdatePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_TIMER_UPDATE, payload))
            .await
    }

    /// `server.timer.delete` — CAS tombstone-delete a Timer definition (#3807).
    pub async fn timer_delete(
        &mut self,
        payload: nession_protocol::contracts::timer::v1::TimerDeletePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerDeleteResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_TIMER_DELETE, payload))
            .await
    }

    /// `server.timer.pause` — CAS pause a Timer (#3807).
    pub async fn timer_pause(
        &mut self,
        payload: nession_protocol::contracts::timer::v1::TimerPausePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_TIMER_PAUSE, payload))
            .await
    }

    /// `server.timer.resume` — CAS resume a Timer (#3807).
    pub async fn timer_resume(
        &mut self,
        payload: nession_protocol::contracts::timer::v1::TimerResumePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerMutationResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_TIMER_RESUME, payload))
            .await
    }

    /// `server.timer.assignments` — list resolved Timer assignments (#3807).
    pub async fn timer_assignments(
        &mut self,
        payload: nession_protocol::contracts::timer::v1::TimerAssignmentsPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerAssignmentsResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_TIMER_ASSIGNMENTS, payload))
            .await
    }

    /// `server.timer.runs` — list sanitized durable run history (#3809).
    pub async fn timer_runs(
        &mut self,
        payload: nession_protocol::contracts::timer::v1::TimerRunsListPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerRunsListResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_TIMER_RUNS, payload))
            .await
    }

    /// `server.timer.trigger` — manually trigger one Timer run (#3809).
    pub async fn timer_trigger(
        &mut self,
        payload: nession_protocol::contracts::timer::v1::TimerTriggerNowPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerTriggerNowResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_TIMER_TRIGGER, payload))
            .await
    }

    /// `server.timer.cancel-run` — cancel one active Timer run (#3809).
    pub async fn timer_cancel_run(
        &mut self,
        payload: nession_protocol::contracts::timer::v1::TimerCancelRunPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerCancelRunResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_TIMER_CANCEL_RUN, payload))
            .await
    }

    /// `server.timer.keep-session` — atomically detach managed Session lifecycle (#5675).
    pub async fn timer_keep_session(
        &mut self,
        payload: nession_protocol::contracts::timer::v1::TimerKeepSessionPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerKeepSessionResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_TIMER_KEEP_SESSION, payload))
            .await
    }

    /// `server.timer.run-timeline` — read Agent-local Run Timeline on demand (#5773).
    pub async fn timer_run_timeline(
        &mut self,
        payload: nession_protocol::contracts::timer::v1::TimerRunTimelinePayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerRunTimelineResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_TIMER_RUN_TIMELINE, payload))
            .await
    }

    /// `server.timer.run-log` — read Agent-local Execution Log on demand (#5773).
    pub async fn timer_run_log(
        &mut self,
        payload: nession_protocol::contracts::timer::v1::TimerRunLogPayload,
    ) -> Result<nession_protocol::contracts::timer::v1::TimerRunLogResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_TIMER_RUN_LOG, payload))
            .await
    }

    /// `server.worker.list` — list Server-owned reusable Workers (#5770, #5884).
    pub async fn worker_list(
        &mut self,
        payload: nession_protocol::contracts::worker::v1::WorkerListPayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerListResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_WORKER_LIST, payload))
            .await
    }

    /// `server.worker.get` — read one Worker definition and current revision (#5770, #5884).
    pub async fn worker_get(
        &mut self,
        payload: nession_protocol::contracts::worker::v1::WorkerGetPayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerGetResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_WORKER_GET, payload))
            .await
    }

    /// `server.worker.create` — create a reusable Worker definition (#5770, #5884).
    pub async fn worker_create(
        &mut self,
        payload: nession_protocol::contracts::worker::v1::WorkerCreatePayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerMutationResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_WORKER_CREATE, payload))
            .await
    }

    /// `server.worker.update` — CAS-guarded update of a Worker definition (#5770, #5884).
    pub async fn worker_update(
        &mut self,
        payload: nession_protocol::contracts::worker::v1::WorkerUpdatePayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerMutationResponsePayload, ClientError>
    {
        self.request(proto_msg(wire::SERVER_WORKER_UPDATE, payload))
            .await
    }

    /// `server.worker.run` — launch a Session from a Worker template (#5770, #5884).
    ///
    /// Uses a longer timeout because launching creates a Session, enters the
    /// configured provider, and submits the composed prompt.
    pub async fn worker_run(
        &mut self,
        payload: nession_protocol::contracts::worker::v1::WorkerRunPayload,
    ) -> Result<nession_protocol::contracts::worker::v1::WorkerRunResponsePayload, ClientError>
    {
        self.request_within(
            proto_msg(wire::SERVER_WORKER_RUN, payload),
            Duration::from_secs(60),
        )
        .await
    }

    // ── Memory Runtime P2b (`#5894`) ────────────────────────────────────

    /// `server.memory.config.get` — read per-Project opt-in Memory policy & shard catalog.
    pub async fn memory_config_get(
        &mut self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryConfigGetPayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryConfigGetResponsePayload,
        ClientError,
    > {
        self.request(proto_msg(wire::SERVER_MEMORY_CONFIG_GET, payload))
            .await
    }

    /// `server.memory.config.update` — CAS-guarded update of per-Project Memory policy & shard catalog.
    pub async fn memory_config_update(
        &mut self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryConfigUpdatePayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryConfigUpdateResponsePayload,
        ClientError,
    > {
        self.request(proto_msg(wire::SERVER_MEMORY_CONFIG_UPDATE, payload))
            .await
    }

    /// `server.memory.status` — aggregate Memory policies, shard catalog, and node statuses.
    pub async fn memory_status(
        &mut self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryStatusPayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryStatusResponsePayload,
        ClientError,
    > {
        self.request(proto_msg(wire::SERVER_MEMORY_STATUS, payload))
            .await
    }

    /// `server.memory.search` — cross-node offline SQLite FTS5 search over active curated records.
    pub async fn memory_search(
        &mut self,
        payload: nession_protocol::contracts::memory::v1::ServerMemorySearchPayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemorySearchResponsePayload,
        ClientError,
    > {
        self.request(proto_msg(wire::SERVER_MEMORY_SEARCH, payload))
            .await
    }

    /// `server.memory.retrieve` — tiered retrieval (`<=7d` hot + active curated) and explicit cold fetch.
    pub async fn memory_retrieve(
        &mut self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryRetrievePayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRetrieveResponsePayload,
        ClientError,
    > {
        self.request(proto_msg(wire::SERVER_MEMORY_RETRIEVE, payload))
            .await
    }

    /// `server.memory.record.stage` — stage a candidate curated record on an Agent.
    pub async fn memory_record_stage(
        &mut self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordStagePayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload,
        ClientError,
    > {
        self.request(proto_msg(wire::SERVER_MEMORY_RECORD_STAGE, payload))
            .await
    }

    /// `server.memory.record.promote` — promote a curated record to `main` on an Agent.
    pub async fn memory_record_promote(
        &mut self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordPromotePayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload,
        ClientError,
    > {
        self.request(proto_msg(wire::SERVER_MEMORY_RECORD_PROMOTE, payload))
            .await
    }

    /// `server.memory.record.resolve` — explicitly resolve a contested claim into `version + 1`.
    pub async fn memory_record_resolve(
        &mut self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordResolvePayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload,
        ClientError,
    > {
        self.request(proto_msg(wire::SERVER_MEMORY_RECORD_RESOLVE, payload))
            .await
    }

    /// `server.memory.record.retract` — logically retract a record and hide it from default search.
    pub async fn memory_record_retract(
        &mut self,
        payload: nession_protocol::contracts::memory::v1::ServerMemoryRecordRetractPayload,
    ) -> Result<
        nession_protocol::contracts::memory::v1::ServerMemoryRecordRetractResponsePayload,
        ClientError,
    > {
        self.request(proto_msg(wire::SERVER_MEMORY_RECORD_RETRACT, payload))
            .await
    }

    // ── Unified Coding Agent Protocol P0 consumers (#5710) ───────────────

    pub async fn coding_agent_providers_v3(
        &mut self,
        payload: nession_protocol::contracts::coding_agent::ProvidersRequestV3,
    ) -> Result<nession_protocol::contracts::coding_agent::ProvidersResponseV3, ClientError> {
        self.request(proto_msg(wire::AGENT_CODING_AGENT_PROVIDERS, payload))
            .await
    }

    pub async fn coding_agent_status_v2(
        &mut self,
        payload: nession_protocol::contracts::coding_agent::StatusRequestV2,
    ) -> Result<nession_protocol::contracts::coding_agent::StatusResponseV2, ClientError> {
        self.request(proto_msg(wire::AGENT_CODING_AGENT_STATUS, payload))
            .await
    }

    pub async fn coding_agent_conversations_v3(
        &mut self,
        payload: nession_protocol::contracts::coding_agent::ConversationsRequestV3,
    ) -> Result<nession_protocol::contracts::coding_agent::ConversationsResponseV3, ClientError>
    {
        self.request(proto_msg(wire::AGENT_CODING_AGENT_CONVERSATIONS, payload))
            .await
    }

    pub async fn coding_agent_messages_v3(
        &mut self,
        payload: nession_protocol::contracts::coding_agent::MessagesRequestV3,
    ) -> Result<nession_protocol::contracts::coding_agent::MessagesResponseV3, ClientError> {
        self.request(proto_msg(wire::AGENT_CODING_AGENT_MESSAGES, payload))
            .await
    }

    pub async fn coding_agent_changes_v1(
        &mut self,
        payload: nession_protocol::contracts::coding_agent::ChangesRequestV1,
    ) -> Result<nession_protocol::contracts::coding_agent::ChangesResponseV1, ClientError> {
        self.request(proto_msg(wire::AGENT_CODING_AGENT_CHANGES, payload))
            .await
    }

    pub async fn coding_agent_permissions_v1(
        &mut self,
        payload: nession_protocol::contracts::coding_agent::PermissionsRequestV1,
    ) -> Result<nession_protocol::contracts::coding_agent::PermissionsResponseV1, ClientError> {
        self.request(proto_msg(wire::AGENT_CODING_AGENT_PERMISSIONS, payload))
            .await
    }

    pub async fn coding_agent_enter_v2(
        &mut self,
        payload: nession_protocol::contracts::coding_agent::EnterRequestV2,
    ) -> Result<nession_protocol::contracts::coding_agent::EnterResponseV2, ClientError> {
        self.request(proto_msg(wire::AGENT_CODING_AGENT_ENTER, payload))
            .await
    }

    pub async fn coding_agent_submit_v2(
        &mut self,
        payload: nession_protocol::contracts::coding_agent::SubmitRequestV2,
    ) -> Result<nession_protocol::contracts::coding_agent::SubmitResponseV2, ClientError> {
        self.request(proto_msg(wire::AGENT_CODING_AGENT_SUBMIT, payload))
            .await
    }

    pub async fn coding_agent_cancel_v2(
        &mut self,
        payload: nession_protocol::contracts::coding_agent::CancelRequestV2,
    ) -> Result<nession_protocol::contracts::coding_agent::CancelResponseV2, ClientError> {
        self.request(proto_msg(wire::AGENT_CODING_AGENT_CANCEL, payload))
            .await
    }

    pub async fn coding_agent_exit_v2(
        &mut self,
        payload: nession_protocol::contracts::coding_agent::ExitRequestV2,
    ) -> Result<nession_protocol::contracts::coding_agent::ExitResponseV2, ClientError> {
        self.request(proto_msg(wire::AGENT_CODING_AGENT_EXIT, payload))
            .await
    }

    pub async fn coding_agent_permission_respond_v1(
        &mut self,
        payload: nession_protocol::contracts::coding_agent::PermissionRespondRequestV1,
    ) -> Result<nession_protocol::contracts::coding_agent::PermissionRespondResponseV1, ClientError>
    {
        self.request(proto_msg(
            wire::AGENT_CODING_AGENT_PERMISSION_RESPOND,
            payload,
        ))
        .await
    }

    pub async fn coding_agent_receipt_lookup_v1(
        &mut self,
        payload: nession_protocol::contracts::coding_agent::ReceiptLookupRequestV1,
    ) -> Result<nession_protocol::contracts::coding_agent::ReceiptLookupResponseV1, ClientError>
    {
        self.request(proto_msg(wire::AGENT_CODING_AGENT_RECEIPT, payload))
            .await
    }

    pub async fn coding_agent_events_subscribe_v1(
        &mut self,
        payload: nession_protocol::contracts::coding_agent::EventsSubscribeRequestV1,
    ) -> Result<nession_protocol::contracts::coding_agent::EventsSubscribeResponseV1, ClientError>
    {
        self.request(proto_msg(
            wire::AGENT_CODING_AGENT_EVENTS_SUBSCRIBE,
            payload,
        ))
        .await
    }
}

impl UnitRequest for nession_protocol::contracts::timer::v1::TimerCreatePayload {
    type Reply = nession_protocol::contracts::timer::v1::TimerMutationResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::timer::v1::TimerKeepSessionPayload {
    type Reply = nession_protocol::contracts::timer::v1::TimerKeepSessionResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::timer::v1::TimerRunTimelinePayload {
    type Reply = nession_protocol::contracts::timer::v1::TimerRunTimelineResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::timer::v1::TimerRunLogPayload {
    type Reply = nession_protocol::contracts::timer::v1::TimerRunLogResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::timer::v1::TimerGetPayload {
    type Reply = nession_protocol::contracts::timer::v1::TimerGetResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::timer::v1::TimerListPayload {
    type Reply = nession_protocol::contracts::timer::v1::TimerListResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::timer::v1::TimerUpdatePayload {
    type Reply = nession_protocol::contracts::timer::v1::TimerMutationResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::timer::v1::TimerDeletePayload {
    type Reply = nession_protocol::contracts::timer::v1::TimerDeleteResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::timer::v1::TimerPausePayload {
    type Reply = nession_protocol::contracts::timer::v1::TimerMutationResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::timer::v1::TimerResumePayload {
    type Reply = nession_protocol::contracts::timer::v1::TimerMutationResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::timer::v1::TimerAssignmentsPayload {
    type Reply = nession_protocol::contracts::timer::v1::TimerAssignmentsResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::timer::v1::TimerRunsListPayload {
    type Reply = nession_protocol::contracts::timer::v1::TimerRunsListResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::timer::v1::TimerTriggerNowPayload {
    type Reply = nession_protocol::contracts::timer::v1::TimerTriggerNowResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::timer::v1::TimerCancelRunPayload {
    type Reply = nession_protocol::contracts::timer::v1::TimerCancelRunResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::worker::v1::WorkerListPayload {
    type Reply = nession_protocol::contracts::worker::v1::WorkerListResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::worker::v1::WorkerGetPayload {
    type Reply = nession_protocol::contracts::worker::v1::WorkerGetResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::worker::v1::WorkerCreatePayload {
    type Reply = nession_protocol::contracts::worker::v1::WorkerMutationResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::worker::v1::WorkerUpdatePayload {
    type Reply = nession_protocol::contracts::worker::v1::WorkerMutationResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::worker::v1::WorkerRunPayload {
    type Reply = nession_protocol::contracts::worker::v1::WorkerRunResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::memory::v1::ServerMemoryConfigGetPayload {
    type Reply = nession_protocol::contracts::memory::v1::ServerMemoryConfigGetResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::memory::v1::ServerMemoryConfigUpdatePayload {
    type Reply = nession_protocol::contracts::memory::v1::ServerMemoryConfigUpdateResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::memory::v1::ServerMemoryStatusPayload {
    type Reply = nession_protocol::contracts::memory::v1::ServerMemoryStatusResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::memory::v1::ServerMemorySearchPayload {
    type Reply = nession_protocol::contracts::memory::v1::ServerMemorySearchResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::memory::v1::ServerMemoryRetrievePayload {
    type Reply = nession_protocol::contracts::memory::v1::ServerMemoryRetrieveResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::memory::v1::ServerMemoryRecordStagePayload {
    type Reply = nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::memory::v1::ServerMemoryRecordPromotePayload {
    type Reply = nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::memory::v1::ServerMemoryRecordResolvePayload {
    type Reply = nession_protocol::contracts::memory::v1::ServerMemoryRecordMutationResponsePayload;
}
impl UnitRequest for nession_protocol::contracts::memory::v1::ServerMemoryRecordRetractPayload {
    type Reply = nession_protocol::contracts::memory::v1::ServerMemoryRecordRetractResponsePayload;
}

impl UnitRequest for nession_protocol::contracts::coding_agent::ProvidersRequestV3 {
    type Reply = nession_protocol::contracts::coding_agent::ProvidersResponseV3;
}
impl UnitRequest for nession_protocol::contracts::coding_agent::StatusRequestV2 {
    type Reply = nession_protocol::contracts::coding_agent::StatusResponseV2;
}
impl UnitRequest for nession_protocol::contracts::coding_agent::ConversationsRequestV3 {
    type Reply = nession_protocol::contracts::coding_agent::ConversationsResponseV3;
}
impl UnitRequest for nession_protocol::contracts::coding_agent::MessagesRequestV3 {
    type Reply = nession_protocol::contracts::coding_agent::MessagesResponseV3;
}
impl UnitRequest for nession_protocol::contracts::coding_agent::ChangesRequestV1 {
    type Reply = nession_protocol::contracts::coding_agent::ChangesResponseV1;
}
impl UnitRequest for nession_protocol::contracts::coding_agent::PermissionsRequestV1 {
    type Reply = nession_protocol::contracts::coding_agent::PermissionsResponseV1;
}
impl UnitRequest for nession_protocol::contracts::coding_agent::EnterRequestV2 {
    type Reply = nession_protocol::contracts::coding_agent::EnterResponseV2;
}
impl UnitRequest for nession_protocol::contracts::coding_agent::SubmitRequestV2 {
    type Reply = nession_protocol::contracts::coding_agent::SubmitResponseV2;
}
impl UnitRequest for nession_protocol::contracts::coding_agent::CancelRequestV2 {
    type Reply = nession_protocol::contracts::coding_agent::CancelResponseV2;
}
impl UnitRequest for nession_protocol::contracts::coding_agent::ExitRequestV2 {
    type Reply = nession_protocol::contracts::coding_agent::ExitResponseV2;
}
impl UnitRequest for nession_protocol::contracts::coding_agent::PermissionRespondRequestV1 {
    type Reply = nession_protocol::contracts::coding_agent::PermissionRespondResponseV1;
}
impl UnitRequest for nession_protocol::contracts::coding_agent::ReceiptLookupRequestV1 {
    type Reply = nession_protocol::contracts::coding_agent::ReceiptLookupResponseV1;
}
impl UnitRequest for nession_protocol::contracts::coding_agent::EventsSubscribeRequestV1 {
    type Reply = nession_protocol::contracts::coding_agent::EventsSubscribeResponseV1;
}
