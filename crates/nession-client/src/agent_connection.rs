//! A management socket to **one explicitly named Agent** (`#565`).
//!
//! This is deliberately separate from [`crate::P2pConnection`]:
//!
//! * `P2pConnection` is the terminal **data** path. It is opened from a
//!   Server-issued, session-scoped credential and is handed to a terminal.
//! * `AgentConnection` is a **management** path for the `agent.session.*`
//!   units. It exists because MCP's `nession_agent_*` tools answer for an
//!   explicitly named node, and two hosting modes have no Server-minted path
//!   that can answer that question directly: a standalone MCP host talks to a
//!   standalone Agent's operator token, and Server-embedded MCP needs an
//!   Agent's own truth rather than the Server registry.
//!
//! The credential is the Agent's durable Agent Token, presented as the first
//! `client.auth` frame — never a token this client invents and never the
//! Server Token. The same verifier guards the terminal data path.
//!
//! Every method correlates by request id and raises the Agent's own refusal as
//! [`ClientError::AgentRefused`]; a refusal is a delivered answer, not a
//! transport failure.

use std::time::Duration;

use nession_protocol::contracts::mcp::v1::{McpToolCallPayload, McpToolCallReply};
use nession_protocol::contracts::session::v1::{
    AgentSessionListPayload, SessionCaptureMode, SessionCapturePayload, SessionCaptureResponse,
    SessionCreatePayload, SessionCreateResponse, SessionInitialMetadata, SessionInputAction,
    SessionInputPayload, SessionInputResponse, SessionKillPayload, SessionKillResponse,
    SessionListResponse, SessionMetadataGetPayload, SessionMetadataPatchPayload,
    SessionMetadataResponse, SessionRef,
};
use nession_protocol::Message;
use serde_json::Value;

use crate::connection::{
    authenticate_agent_with_capabilities, open_ws, request_envelope, WsStream,
    DEFAULT_REQUEST_TIMEOUT,
};
use crate::error::ClientError;
use crate::unit::proto_msg;
use crate::wire;

/// A Session create can wait on tmux; give it more room than a prompt query.
const CREATE_TIMEOUT: Duration = Duration::from_secs(35);

/// A capture reads a coherent snapshot; the Agent bounds retries and tmux
/// queries, so the client's window is wider than one query but finite.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(20);

/// An input batch can wait behind other Session mutations and the Agent's
/// attach; it is not a prompt query.
const INPUT_TIMEOUT: Duration = Duration::from_secs(35);

/// An authenticated management connection to one Agent.
pub struct AgentConnection {
    ws: WsStream,
    seq: u64,
    negotiated_capabilities: Vec<String>,
}

impl AgentConnection {
    /// Dial an Agent's management socket with its durable Agent Token.
    pub async fn connect(endpoint: &str, agent_token: &str) -> Result<Self, ClientError> {
        Self::connect_with_capabilities(endpoint, agent_token, Vec::new()).await
    }

    /// Dial an Agent's management socket declaring explicit client capabilities (#4832).
    pub async fn connect_with_capabilities(
        endpoint: &str,
        agent_token: &str,
        capabilities: Vec<String>,
    ) -> Result<Self, ClientError> {
        let mut ws = open_ws(endpoint).await?;
        let mut seq = 0;
        let reply = authenticate_agent_with_capabilities(
            &mut ws,
            &mut seq,
            agent_token,
            None,
            capabilities,
        )
        .await?;
        Ok(Self {
            ws,
            seq,
            negotiated_capabilities: reply.capabilities,
        })
    }

    /// Capabilities negotiated with the Agent during `client.auth` (#4832).
    pub fn negotiated_capabilities(&self) -> &[String] {
        &self.negotiated_capabilities
    }

    /// Whether the Agent negotiated `session.scoped_id.v1` (#4832).
    pub fn supports_scoped_session_id(&self) -> bool {
        nession_protocol::contracts::session::v1::supports_scoped_session_id(
            &self.negotiated_capabilities,
        )
    }

    /// Send one unit and return its delivered payload.
    ///
    /// The Agent answers success with `msg_type: "ok"` and failure with
    /// `msg_type: "error"`; both are correlated by id for us, so a frame whose
    /// id is not ours is skipped by [`request_envelope`] rather than mistaken
    /// for this call's answer.
    ///
    /// Takes the built envelope rather than a wire name so every call site
    /// names its wire through [`proto_msg`] with a `wire::` constant — the
    /// shape `scripts/protocol-gate.mjs` resolves to a provider.
    async fn request<P: serde::Serialize>(
        &mut self,
        request: Message<P>,
        timeout: Duration,
    ) -> Result<Value, ClientError> {
        let wire_name = request.msg_type.clone();
        let (msg_type, payload) =
            request_envelope(&mut self.ws, &mut self.seq, request, timeout).await?;

        if msg_type == "error" {
            let code = payload
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("error")
                .to_string();
            let message = payload
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("the agent refused the request")
                .to_string();
            return Err(ClientError::AgentRefused {
                wire: wire_name,
                code,
                message,
            });
        }
        if msg_type != "ok" {
            return Err(ClientError::UnexpectedReply {
                wire: wire_name,
                got: msg_type,
            });
        }
        Ok(payload)
    }

    /// `agent.session.list` — the Agent's real tmux Sessions.
    pub async fn list_sessions(&mut self) -> Result<SessionListResponse, ClientError> {
        let payload = self
            .request(
                proto_msg(wire::AGENT_SESSION_LIST, AgentSessionListPayload {}),
                DEFAULT_REQUEST_TIMEOUT,
            )
            .await?;
        serde_json::from_value(payload).map_err(|source| ClientError::Reply {
            wire: wire::AGENT_SESSION_LIST.to_string(),
            source,
        })
    }

    /// `agent.session.metadata.get` — one Session's work context (#4007).
    pub async fn get_session_metadata(
        &mut self,
        name: &str,
    ) -> Result<SessionMetadataResponse, ClientError> {
        let payload = self
            .request(
                proto_msg(
                    wire::AGENT_SESSION_METADATA_GET,
                    SessionMetadataGetPayload {
                        name: name.to_string(),
                    },
                ),
                DEFAULT_REQUEST_TIMEOUT,
            )
            .await?;
        serde_json::from_value(payload).map_err(|source| ClientError::Reply {
            wire: wire::AGENT_SESSION_METADATA_GET.to_string(),
            source,
        })
    }

    /// `agent.session.metadata.patch` — partial update at the Agent owner.
    pub async fn patch_session_metadata(
        &mut self,
        payload: SessionMetadataPatchPayload,
    ) -> Result<SessionMetadataResponse, ClientError> {
        let reply = self
            .request(
                proto_msg(wire::AGENT_SESSION_METADATA_PATCH, payload),
                DEFAULT_REQUEST_TIMEOUT,
            )
            .await?;
        serde_json::from_value(reply).map_err(|source| ClientError::Reply {
            wire: wire::AGENT_SESSION_METADATA_PATCH.to_string(),
            source,
        })
    }

    /// `agent.mcp.tool.call` — one Extension-contributed Tool call on the
    /// direct Agent connection (`#3778`).
    ///
    /// The Agent validates that the named target is itself and executes
    /// through the same composed catalog its embedded MCP endpoint serves.
    pub async fn call_mcp_tool(
        &mut self,
        agent_id: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<McpToolCallReply, ClientError> {
        let payload = self
            .request(
                proto_msg(
                    wire::AGENT_MCP_TOOL_CALL,
                    McpToolCallPayload {
                        agent_id: agent_id.to_string(),
                        tool: tool.to_string(),
                        contract: None,
                        arguments,
                    },
                ),
                DEFAULT_REQUEST_TIMEOUT,
            )
            .await?;
        serde_json::from_value(payload).map_err(|source| ClientError::Reply {
            wire: wire::AGENT_MCP_TOOL_CALL.to_string(),
            source,
        })
    }

    /// `agent.session.create` — create a tmux Session on the Agent.
    ///
    /// `initial_metadata` is the optional creation-time work context (#4081);
    /// the Agent validates it before any Session side effect and commits it
    /// with the create.
    pub async fn create_session(
        &mut self,
        name: &str,
        working_dir: Option<&str>,
        initial_metadata: Option<SessionInitialMetadata>,
        parent: Option<SessionRef>,
    ) -> Result<SessionCreateResponse, ClientError> {
        let payload = self
            .request(
                proto_msg(
                    wire::AGENT_SESSION_CREATE,
                    SessionCreatePayload {
                        name: name.to_string(),
                        // The Agent owns the creation width (#2487): `terminal_cols:
                        // None` makes it use its own configured value, and the
                        // legacy width/height are placeholders it ignores.
                        width: 80,
                        height: 24,
                        working_dir: working_dir.map(str::to_owned),
                        env_snapshots: Vec::new(),
                        binding_profiles: Vec::new(),
                        binding_revision: None,
                        terminal_cols: None,
                        // #565's node tool has no Sandbox parameter; omitting
                        // the policy lets the Agent apply its configured
                        // default (#2681).
                        sandbox: None,
                        managed: None,
                        initial_metadata,
                        parent,
                    },
                ),
                CREATE_TIMEOUT,
            )
            .await?;
        serde_json::from_value(payload).map_err(|source| ClientError::Reply {
            wire: wire::AGENT_SESSION_CREATE.to_string(),
            source,
        })
    }

    /// `agent.session.kill` — kill a tmux Session on the Agent.
    ///
    /// `expected_instance_id` is the caller-observed incarnation precondition
    /// (#4302): `Some` binds the kill to that durable tmux instance and the
    /// Agent refuses a same-name replacement as a `conflict`; `None` is the
    /// legacy name-addressed kill.
    pub async fn kill_session(
        &mut self,
        name: &str,
        expected_instance_id: Option<&str>,
    ) -> Result<SessionKillResponse, ClientError> {
        let payload = self
            .request(
                proto_msg(
                    wire::AGENT_SESSION_KILL,
                    SessionKillPayload {
                        name: name.to_string(),
                        expected_instance_id: expected_instance_id.map(str::to_owned),
                    },
                ),
                DEFAULT_REQUEST_TIMEOUT,
            )
            .await?;
        serde_json::from_value(payload).map_err(|source| ClientError::Reply {
            wire: wire::AGENT_SESSION_KILL.to_string(),
            source,
        })
    }

    /// `agent.session.capture` — one coherent Agent-owned snapshot of a
    /// Session's screen and bounded scrollback (#4860).
    ///
    /// `expected_instance_id` is the caller-observed durable tmux instance and
    /// is required by the Agent: a same-name replacement is refused as a
    /// `conflict` rather than silently captured.
    pub async fn capture_session(
        &mut self,
        name: &str,
        expected_instance_id: &str,
        mode: SessionCaptureMode,
        history_lines: u32,
    ) -> Result<SessionCaptureResponse, ClientError> {
        let payload = self
            .request(
                proto_msg(
                    wire::AGENT_SESSION_CAPTURE,
                    SessionCapturePayload {
                        name: name.to_string(),
                        expected_instance_id: expected_instance_id.to_string(),
                        mode,
                        history_lines,
                    },
                ),
                CAPTURE_TIMEOUT,
            )
            .await?;
        serde_json::from_value(payload).map_err(|source| ClientError::Reply {
            wire: wire::AGENT_SESSION_CAPTURE.to_string(),
            source,
        })
    }

    /// `agent.session.input` — one validated literal input batch (#4860).
    ///
    /// The reply is a delivery receipt: `refused` and `unknown` are delivered
    /// answers, not transport errors.
    pub async fn input_session(
        &mut self,
        name: &str,
        expected_instance_id: &str,
        actions: Vec<SessionInputAction>,
        take_control: bool,
    ) -> Result<SessionInputResponse, ClientError> {
        let payload = self
            .request(
                proto_msg(
                    wire::AGENT_SESSION_INPUT,
                    SessionInputPayload {
                        name: name.to_string(),
                        expected_instance_id: expected_instance_id.to_string(),
                        actions,
                        take_control,
                    },
                ),
                INPUT_TIMEOUT,
            )
            .await?;
        serde_json::from_value(payload).map_err(|source| ClientError::Reply {
            wire: wire::AGENT_SESSION_INPUT.to_string(),
            source,
        })
    }

    /// `agent.image.mount` over a direct Agent P2P socket (#4930).
    pub async fn agent_image_mount(
        &mut self,
        payload: nession_protocol::contracts::image::v1::ServerAgentImageMountPayload,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageMountResponse, ClientError> {
        let reply = self
            .request(
                proto_msg(wire::AGENT_IMAGE_MOUNT, payload),
                Duration::from_secs(300),
            )
            .await?;
        serde_json::from_value(reply).map_err(|source| ClientError::Reply {
            wire: wire::AGENT_IMAGE_MOUNT.to_string(),
            source,
        })
    }

    /// `agent.image.unmount` over a direct Agent P2P socket (#4930).
    pub async fn agent_image_unmount(
        &mut self,
        payload: nession_protocol::contracts::image::v1::ServerAgentImageUnmountPayload,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageUnmountResponse, ClientError>
    {
        let reply = self
            .request(
                proto_msg(wire::AGENT_IMAGE_UNMOUNT, payload),
                Duration::from_secs(60),
            )
            .await?;
        serde_json::from_value(reply).map_err(|source| ClientError::Reply {
            wire: wire::AGENT_IMAGE_UNMOUNT.to_string(),
            source,
        })
    }

    /// `agent.image.mounts` over a direct Agent P2P socket (#4930).
    pub async fn agent_image_mounts(
        &mut self,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageMountsResponse, ClientError> {
        let reply = self
            .request(
                proto_msg(
                    wire::AGENT_IMAGE_MOUNTS,
                    nession_protocol::contracts::image::v1::ServerAgentImageMountsPayload {
                        request_id: uuid::Uuid::new_v4().to_string(),
                    },
                ),
                Duration::from_secs(15),
            )
            .await?;
        serde_json::from_value(reply).map_err(|source| ClientError::Reply {
            wire: wire::AGENT_IMAGE_MOUNTS.to_string(),
            source,
        })
    }

    /// `agent.image.operation` over a direct Agent P2P socket (#4930).
    pub async fn agent_image_operation(
        &mut self,
        operation_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageOperationResponse, ClientError>
    {
        let reply = self
            .request(
                proto_msg(
                    wire::AGENT_IMAGE_OPERATION,
                    nession_protocol::contracts::image::v1::ServerAgentImageOperationPayload {
                        request_id: uuid::Uuid::new_v4().to_string(),
                        operation_id: operation_id.to_string(),
                    },
                ),
                Duration::from_secs(15),
            )
            .await?;
        serde_json::from_value(reply).map_err(|source| ClientError::Reply {
            wire: wire::AGENT_IMAGE_OPERATION.to_string(),
            source,
        })
    }

    /// `agent.session.image.mount` over a direct Agent P2P socket (#4930).
    pub async fn session_image_mount(
        &mut self,
        payload: nession_protocol::contracts::session::v1::ServerSessionImageMountPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageMountResponse, ClientError>
    {
        let reply = self
            .request(
                proto_msg(wire::AGENT_SESSION_IMAGE_MOUNT, payload),
                Duration::from_secs(300),
            )
            .await?;
        serde_json::from_value(reply).map_err(|source| ClientError::Reply {
            wire: wire::AGENT_SESSION_IMAGE_MOUNT.to_string(),
            source,
        })
    }

    /// `agent.session.image.unmount` over a direct Agent P2P socket (#4930).
    pub async fn session_image_unmount(
        &mut self,
        payload: nession_protocol::contracts::session::v1::ServerSessionImageUnmountPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageUnmountResponse, ClientError>
    {
        let reply = self
            .request(
                proto_msg(wire::AGENT_SESSION_IMAGE_UNMOUNT, payload),
                Duration::from_secs(60),
            )
            .await?;
        serde_json::from_value(reply).map_err(|source| ClientError::Reply {
            wire: wire::AGENT_SESSION_IMAGE_UNMOUNT.to_string(),
            source,
        })
    }

    /// `agent.session.image.mounts` over a direct Agent P2P socket (#4930).
    pub async fn session_image_mounts(
        &mut self,
        payload: nession_protocol::contracts::session::v1::ServerSessionImageMountsPayload,
    ) -> Result<nession_protocol::contracts::session::v1::SessionImageMountsResponse, ClientError>
    {
        let reply = self
            .request(
                proto_msg(wire::AGENT_SESSION_IMAGE_MOUNTS, payload),
                Duration::from_secs(15),
            )
            .await?;
        serde_json::from_value(reply).map_err(|source| ClientError::Reply {
            wire: wire::AGENT_SESSION_IMAGE_MOUNTS.to_string(),
            source,
        })
    }

    /// Close the socket.
    pub async fn close(mut self) -> Result<(), ClientError> {
        self.ws
            .close(None)
            .await
            .map_err(|source| ClientError::Send {
                wire: "close".to_string(),
                source,
            })
    }
}
