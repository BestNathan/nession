#![allow(clippy::expect_used, clippy::indexing_slicing)]

//! Protocol and registry conformance (`#3264` SC-01/02/03/05/06/07).
//!
//! The service is mounted on a real TCP listener and spoken to two ways:
//!
//! * raw HTTP, so required headers, version errors, auth, Origin and the
//!   legacy session lifecycle are observed on the wire;
//! * the official `rmcp` client, so `2026-07-28` and `2025-03-26` are proven
//!   by an independent implementation rather than by the server's own tests.

use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use nession_mcp::backend::{ClusterBackend, NodeBackend};
use nession_mcp::error::ToolError;
use nession_mcp::http::{self, Sniffed};
use nession_mcp::service::McpService;
use nession_mcp::tools::nession_agent_create_session::SessionCreatedOutput;
use nession_mcp::tools::nession_agent_list_sessions::SessionListOutput;
use nession_mcp::ServiceConfig;
use nession_protocol::contracts::agent::v1::WebAgentsListResponse;
use nession_protocol::contracts::env::v1::{
    ClientEnvDeletePayload, ClientEnvDeleteResponsePayload, ClientEnvGetPayload,
    ClientEnvGetResponsePayload, ClientEnvListResponsePayload, ClientEnvWritePayload,
    ClientEnvWriteResponsePayload,
};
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
use rmcp::model::{CallToolRequestParams, ContentBlock, ProtocolVersion};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::{ClientLifecycleMode, ClientServiceExt};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};

const TOKEN: &str = "mcp-test-token";
const PATH: &str = "/mcp";
const MODERN: &str = "2026-07-28";
const LEGACY: &str = "2025-03-26";

#[derive(Default)]
struct Recorder {
    calls: Mutex<Vec<String>>,
    metadata_reply: Mutex<Option<Value>>,
}

impl Recorder {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("recorder lock").clone()
    }

    fn push(&self, call: impl Into<String>) {
        self.calls.lock().expect("recorder lock").push(call.into());
    }

    fn set_metadata_reply(&self, reply: Value) {
        *self.metadata_reply.lock().expect("metadata reply") = Some(reply);
    }

    fn metadata_reply(&self) -> Option<Value> {
        self.metadata_reply.lock().expect("metadata reply").clone()
    }
}

fn typed<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, ToolError> {
    serde_json::from_value(value).map_err(|error| ToolError::backend(error.to_string()))
}

#[async_trait]
impl ClusterBackend for Recorder {
    async fn list_agents(&self) -> Result<WebAgentsListResponse, ToolError> {
        self.push("cluster.list_agents");
        typed(json!({
            "agents": [{
                "agent_id": "agent-1",
                "hostname": "test-host",
                "ip_address": "127.0.0.1",
                "port": 8080,
                "status": "online",
                "session_count": 0,
                "last_heartbeat": "2026-11-16T00:00:00Z",
                "active_sessions": 0,
                "registered_at": "2026-11-16T00:00:00Z",
                "addresses": [],
                "protocols": null,
                "metadata": {
                    "tmux_version": "3.5",
                    "os_version": "test",
                    "nession_version": "0.35.0",
                    "image_tag": "dev",
                    "architecture": "amd64",
                    "os": "linux"
                }
            }]
        }))
    }

    async fn list_sessions(
        &self,
        agent_id: Option<&str>,
        force: bool,
    ) -> Result<WebSessionsListResponse, ToolError> {
        self.push(format!(
            "cluster.list_sessions:{}:{force}",
            agent_id.unwrap_or("*")
        ));
        typed(json!({ "sessions": [], "stale_agents": [] }))
    }

    async fn project_list(&self) -> Result<ProjectListResponsePayload, ToolError> {
        self.push("cluster.project_list");
        typed(json!({ "projects": [] }))
    }

    async fn project_get(
        &self,
        payload: ProjectGetPayload,
    ) -> Result<ProjectGetResponsePayload, ToolError> {
        self.push(format!("cluster.project_get:{}", payload.project_id));
        typed(json!({
            "success": true,
            "project": {
                "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
                "name": "Test Project",
                "description": null,
                "source": null,
                "locations": [{
                    "location_id": "loc-00000000-0000-4000-8000-000000000001",
                    "project_id": "project-123e4567-e89b-42d3-a456-426614174000",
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
                "session_defaults": null,
                "image_digest": null,
                "created_at": 1,
                "updated_at": 2
            }
        }))
    }

    async fn create_project_session(
        &self,
        payload: ClientSessionCreatePayload,
    ) -> Result<ClientSessionCreateResponsePayload, ToolError> {
        self.push(format!(
            "cluster.create_project_session:{}:{}:{}",
            payload.agent_id,
            payload.name,
            payload.project_id.as_deref().unwrap_or("none")
        ));
        typed(json!({
            "success": true,
            "session_id": format!("{}:{}", payload.agent_id, payload.name),
            "project_id": payload.project_id,
                    "instance_id": "instance-a",
            "warnings": []
        }))
    }

    async fn env_list(&self) -> Result<ClientEnvListResponsePayload, ToolError> {
        self.push("cluster.env_list");
        typed(json!({ "files": [] }))
    }

    async fn env_get(
        &self,
        payload: ClientEnvGetPayload,
    ) -> Result<ClientEnvGetResponsePayload, ToolError> {
        self.push(format!(
            "cluster.env_get:{}:{}",
            payload.source.as_str(),
            payload.name
        ));
        typed(json!({ "success": true, "content": "PUBLIC=1\n", "in_use_by": [] }))
    }

    async fn env_write(
        &self,
        payload: ClientEnvWritePayload,
    ) -> Result<ClientEnvWriteResponsePayload, ToolError> {
        self.push(format!(
            "cluster.env_write:{}:{}",
            payload.source.as_str(),
            payload.name
        ));
        typed(json!({ "success": true, "exists": false, "warnings": [] }))
    }

    async fn env_delete(
        &self,
        payload: ClientEnvDeletePayload,
    ) -> Result<ClientEnvDeleteResponsePayload, ToolError> {
        self.push(format!(
            "cluster.env_delete:{}:{}",
            payload.source.as_str(),
            payload.name
        ));
        typed(json!({ "success": true }))
    }

    async fn session_env_binding_get(
        &self,
        payload: ClientSessionEnvBindingGetPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
        self.push(format!(
            "cluster.session_env_binding_get:{}",
            payload.session_id
        ));
        typed(json!({
            "success": true,
            "binding": {
                "session_id": payload.session_id,
                "desired_revision": 3,
                "desired_profiles": [],
                "observed": null
            },
            "warnings": []
        }))
    }

    async fn session_env_binding_set(
        &self,
        payload: ClientSessionEnvBindingSetPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
        self.push(format!(
            "cluster.session_env_binding_set:{}:{}:{}",
            payload.session_id,
            payload.expected_revision.unwrap_or_default(),
            payload.profiles.len()
        ));
        typed(json!({ "success": true, "binding": null, "warnings": [] }))
    }

    async fn session_env_binding_reapply(
        &self,
        payload: ClientSessionEnvBindingReapplyPayload,
    ) -> Result<ClientSessionEnvBindingResponsePayload, ToolError> {
        self.push(format!(
            "cluster.session_env_binding_reapply:{}:{}",
            payload.session_id,
            payload.expected_revision.unwrap_or_default()
        ));
        typed(json!({ "success": true, "binding": null, "warnings": [] }))
    }

    async fn image_library_list(
        &self,
        payload: nession_protocol::contracts::image::v1::ImageLibraryListPayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImageLibraryListResponsePayload, ToolError>
    {
        self.push(format!("cluster.image_library_list:{}", payload.repository));
        typed(json!({ "success": true, "entries": [], "total": 0 }))
    }

    async fn image_library_get(
        &self,
        payload: nession_protocol::contracts::image::v1::ImageLibraryGetPayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImageLibraryGetResponsePayload, ToolError>
    {
        self.push(format!("cluster.image_library_get:{}", payload.reference));
        let manifest_digest =
            "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let layer_digest =
            "sha256:1111111111111111111111111111111111111111111111111111111111111111";
        typed(json!({
            "success": true,
            "entry": {
                "image": {
                    "image_id": manifest_digest,
                    "digest": manifest_digest,
                    "size_bytes": 4096,
                    "source": {
                        "kind": "local_directory",
                        "path": "ghcr.io/bestnathan/nession-toolchain:jq-1.8.1"
                    },
                    "packaging": {
                        "compression": "none",
                        "block_size": 4096,
                        "fixed_timestamp": 0,
                        "fixed_uuid": "11111111-1111-4111-8111-111111111111"
                    },
                    "status": "ready",
                    "alias": "jq-1.8.1",
                    "aliases": ["jq-1.8.1"],
                    "created_at": 1700000000,
                    "updated_at": 1700000000
                },
                "repository": "bestnathan/nession-toolchain",
                "tags": ["jq-1.8.1"],
                "manifest_digest": manifest_digest,
                "media_type": "application/vnd.oci.image.manifest.v1+json",
                "kind": "manifest",
                "image_kind": "tool",
                "platform": "linux/amd64",
                "representation": "single_layer",
                "layers": [
                    {
                        "digest": layer_digest,
                        "media_type": "application/vnd.erofs",
                        "size_bytes": 4096,
                        "role": "layer"
                    }
                ],
                "closure": [layer_digest],
                "origin_ref": "ghcr.io/bestnathan/nession-toolchain:jq-1.8.1"
            }
        }))
    }

    async fn image_pull_resolve(
        &self,
        payload: nession_protocol::contracts::image::v1::ImagePullResolvePayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullResolveResponsePayload, ToolError>
    {
        self.push(format!("cluster.image_pull_resolve:{}", payload.reference));
        let digest = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        typed(json!({
            "success": true,
            "resolution": {
                "resolution_id": "res-1",
                "reference": payload.reference,
                "source_registry": "ghcr.io",
                "source_repository": "bestnathan/nession-toolchain",
                "source_digest": digest,
                "source_media_type": "application/vnd.oci.image.manifest.v1+json",
                "selected_manifest_digest": digest,
                "config_digest": digest,
                "layer_digest": digest,
                "image_kind": "toolchain",
                "platform": payload.platform,
                "layer_size": 1024,
                "already_present": false,
                "suggested_repository": "bestnathan/nession-toolchain",
                "suggested_tag": "latest",
                "existing_tag_digest": null
            },
            "error": null,
            "error_kind": null
        }))
    }

    async fn image_pull_submit(
        &self,
        payload: nession_protocol::contracts::image::v1::ImagePullSubmitPayload,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullSubmitResponsePayload, ToolError>
    {
        self.push(format!(
            "cluster.image_pull_submit:{}",
            payload.resolution_id
        ));
        let digest = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        typed(json!({
            "success": true,
            "operation_id": "op-image-pull-1",
            "operation": {
                "operation_id": "op-image-pull-1",
                "request_id": payload.request_id,
                "resolution_id": payload.resolution_id,
                "reference": "ghcr.io/bestnathan/nession-toolchain:latest",
                "local_repository": payload.local_repository,
                "local_tag": payload.local_tag,
                "phase": "downloading",
                "bytes_downloaded": 0,
                "total_bytes": 1024,
                "source_digest": digest,
                "manifest_digest": digest,
                "config_digest": digest,
                "layer_digest": digest,
                "platform": "linux/amd64",
                "already_present": false,
                "updated_at": 1700000000,
                "error": null,
                "error_kind": null
            },
            "current_tag_digest": null,
            "error": null,
            "error_kind": null
        }))
    }

    async fn image_pull_policy_get(
        &self,
    ) -> Result<nession_protocol::contracts::image::v1::ImagePullPolicyGetResponsePayload, ToolError>
    {
        self.push("cluster.image_pull_policy_get".to_string());
        typed(json!({
            "success": true,
            "policy": {
                "enabled": true,
                "origins": ["ghcr.io/bestnathan/"],
                "redirect_hosts": ["pkg-containers.githubusercontent.com"],
                "proxy_configured": false,
                "https_proxy_configured": false,
                "no_proxy_configured": false
            },
            "error": null,
            "error_kind": null
        }))
    }
}

#[async_trait]
impl NodeBackend for Recorder {
    async fn list_sessions(&self, agent_id: &str) -> Result<SessionListOutput, ToolError> {
        self.push(format!("node.list_sessions:{agent_id}"));
        typed(json!({ "sessions": [], "stale_agents": [] }))
    }

    async fn create_session(
        &self,
        agent_id: &str,
        name: &str,
        working_dir: Option<&str>,
        initial_metadata: Option<&SessionInitialMetadata>,
        _parent: Option<&SessionRef>,
    ) -> Result<SessionCreatedOutput, ToolError> {
        let mut entry = format!("node.create:{agent_id}:{name}:{working_dir:?}");
        if initial_metadata.is_some() {
            entry.push_str(":metadata");
        }
        self.push(entry);
        typed(json!({ "name": name, "warnings": [] }))
    }

    async fn kill_session(
        &self,
        agent_id: &str,
        name: &str,
        expected_instance_id: &str,
    ) -> Result<SessionKillResponse, ToolError> {
        self.push(format!(
            "node.kill:{agent_id}:{name}:{expected_instance_id}"
        ));
        typed(json!({ "name": name }))
    }

    async fn capture_session(
        &self,
        agent_id: &str,
        request: SessionCapturePayload,
    ) -> Result<SessionCaptureResponse, ToolError> {
        self.push(format!(
            "node.capture:{agent_id}:{}:{}:{:?}:{}",
            request.name, request.expected_instance_id, request.mode, request.history_lines
        ));
        typed(json!({
            "name": request.name,
            "instance_id": request.expected_instance_id,
            "snapshot_id": "snapshot-fixture",
            "captured_at": "2026-01-01T00:00:00.000Z",
            "mode": "text",
            "rows": 1,
            "cols": 2,
            "cursor": { "row": 0, "col": 1, "known": true },
            "history_lines_returned": 0,
            "history_truncated": false,
            "text": { "screen": "ok", "history": "", "history_omitted": false }
        }))
    }

    async fn input_session(
        &self,
        agent_id: &str,
        request: SessionInputPayload,
    ) -> Result<SessionInputResponse, ToolError> {
        self.push(format!(
            "node.input:{agent_id}:{}:{}:{}",
            request.name,
            request.expected_instance_id,
            request.actions.len()
        ));
        typed(json!({
            "name": request.name,
            "instance_id": request.expected_instance_id,
            "operation_id": "operation-fixture",
            "delivery": "applied",
            "applied_actions": request.actions.len(),
            "applied_bytes": 5,
            "control_generation": 1
        }))
    }

    async fn get_session_metadata(
        &self,
        agent_id: &str,
        name: &str,
    ) -> Result<SessionMetadataResponse, ToolError> {
        self.push(format!("node.get_session_metadata:{agent_id}:{name}"));
        if let Some(reply) = self.metadata_reply() {
            return typed(reply);
        }
        typed(json!({
            "success": true,
            "metadata": { "revision": 0, "tags": [] },
            "instance_id": "instance-a"
        }))
    }

    async fn update_session_metadata(
        &self,
        agent_id: &str,
        request: SessionMetadataPatchPayload,
    ) -> Result<SessionMetadataResponse, ToolError> {
        self.push(format!(
            "node.update_session_metadata:{agent_id}:{}:{}",
            request.name, request.expected_revision
        ));
        if let Some(reply) = self.metadata_reply() {
            return typed(reply);
        }
        typed(json!({
            "success": true,
            "metadata": { "revision": request.expected_revision + 1, "tags": [] },
            "instance_id": request.expected_instance_id
        }))
    }

    async fn agent_image_mount(
        &self,
        payload: nession_protocol::contracts::image::v1::ClientAgentImageMountPayload,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageMountResponse, ToolError> {
        self.push(format!(
            "node.agent_image_mount:{}:{}",
            payload.agent_id, payload.image_digest
        ));
        typed(json!({
            "success": true,
            "binding": {
                "binding_id": "binding-1",
                "owner_type": "agent",
                "agent_id": payload.agent_id,
                "session_name": null,
                "session_instance_id": null,
                "image_digest": payload.image_digest,
                "resolved_manifest_digest": null,
                "mount_digest": payload.image_digest,
                "component_digests": [],
                "alias": payload.alias,
                "physical_path": "/tmp/physical/demo",
                "alias_path": "/tmp/virtual/demo",
                "lifecycle": "temporary",
                "desired_state": "mounted",
                "observed_state": "ready",
                "source": "manual",
                "mount_options": [],
                "tool_env_enabled": false,
                "bin_paths": [],
                "env_applied_future_panes": false,
                "env_applied_live_panes": false,
                "env_conflict_summary": null,
                "created_at": 1700000000,
                "updated_at": 1700000000,
                "revision": 1,
                "consumer_count": 1,
                "mounted": true,
                "error": null
            },
            "operation_id": "op-mount-1",
            "error": null,
            "error_kind": null
        }))
    }

    async fn agent_image_mounts(
        &self,
        agent_id: &str,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageMountsResponse, ToolError> {
        self.push(format!("node.agent_image_mounts:{agent_id}"));
        typed(json!({
            "success": true,
            "agent_id": agent_id,
            "observed_at": 1700000000,
            "mount_manager_available": true,
            "completeness": "complete",
            "physical_mounts": [],
            "bindings": [],
            "mount_runtime_ready": false,
            "mount_runtime_reason": "erofsfuse is not executable",
            "mount_runtime_missing": ["erofsfuse"],
            "corrupted_state_count": 0,
            "error": null
        }))
    }

    async fn agent_image_unmount(
        &self,
        payload: nession_protocol::contracts::image::v1::ClientAgentImageUnmountPayload,
    ) -> Result<nession_protocol::contracts::image::v1::AgentImageUnmountResponse, ToolError> {
        self.push(format!(
            "node.agent_image_unmount:{}:{}",
            payload.agent_id, payload.binding_id
        ));
        typed(json!({
            "success": true,
            "binding_id": payload.binding_id,
            "released": true,
            "physical_unmounted": true,
            "remaining_consumers": 0,
            "operation_id": "op-unmount-1",
            "error": null,
            "error_kind": null
        }))
    }
}

struct SlowNode;

#[async_trait]
impl NodeBackend for SlowNode {
    async fn list_sessions(&self, _agent_id: &str) -> Result<SessionListOutput, ToolError> {
        tokio::time::sleep(Duration::from_millis(500)).await;
        Ok(SessionListOutput {
            sessions: Vec::new(),
            stale_agents: Vec::new(),
        })
    }

    async fn create_session(
        &self,
        _agent_id: &str,
        name: &str,
        _working_dir: Option<&str>,
        _initial_metadata: Option<&SessionInitialMetadata>,
        _parent: Option<&SessionRef>,
    ) -> Result<SessionCreatedOutput, ToolError> {
        Ok(SessionCreatedOutput {
            name: name.to_string(),
            warnings: Vec::new(),
            instance_id: None,
            metadata: None,
            parent: None,
        })
    }

    async fn kill_session(
        &self,
        _agent_id: &str,
        name: &str,
        _expected_instance_id: &str,
    ) -> Result<SessionKillResponse, ToolError> {
        Ok(SessionKillResponse {
            name: name.to_string(),
        })
    }

    async fn get_session_metadata(
        &self,
        _agent_id: &str,
        _name: &str,
    ) -> Result<SessionMetadataResponse, ToolError> {
        typed(json!({
            "success": true,
            "metadata": { "revision": 0, "tags": [] },
            "instance_id": "instance-a"
        }))
    }

    async fn update_session_metadata(
        &self,
        _agent_id: &str,
        request: SessionMetadataPatchPayload,
    ) -> Result<SessionMetadataResponse, ToolError> {
        typed(json!({
            "success": true,
            "metadata": { "revision": request.expected_revision + 1, "tags": [] },
            "instance_id": request.expected_instance_id
        }))
    }
}

struct Harness {
    addr: SocketAddr,
    recorder: Arc<Recorder>,
}

async fn start(recorder: Arc<Recorder>) -> Harness {
    start_with(recorder, Config::default()).await
}

struct Config {
    tool_timeout: Duration,
    allowed_origins: Vec<String>,
    allowed_hosts: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            tool_timeout: Duration::from_secs(2),
            allowed_origins: Vec::new(),
            allowed_hosts: Vec::new(),
        }
    }
}

async fn start_with(recorder: Arc<Recorder>, config: Config) -> Harness {
    let cluster: Arc<dyn ClusterBackend> = recorder.clone();
    let node: Arc<dyn NodeBackend> = recorder.clone();
    let service = Arc::new(
        McpService::new(
            ServiceConfig {
                tool_timeout: config.tool_timeout,
                allowed_origins: config.allowed_origins,
                allowed_hosts: config.allowed_hosts,
                ..ServiceConfig::new(TOKEN)
            },
            cluster,
            node,
        )
        .expect("service"),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("address");
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let service = Arc::clone(&service);
            tokio::spawn(async move {
                if let Ok(Sniffed::Http { stream, .. }) =
                    http::sniff(stream, http::DEFAULT_IO_TIMEOUT).await
                {
                    let _ = service.serve(stream).await;
                }
            });
        }
    });
    Harness { addr, recorder }
}

struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The response body with any chunked transfer coding removed.
    fn decoded_body(&self) -> String {
        let chunked = self
            .header("transfer-encoding")
            .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"));
        if !chunked {
            return self.body.clone();
        }
        let mut decoded = String::new();
        let mut rest = self.body.as_str();
        while let Some((size_line, tail)) = rest.split_once("\r\n") {
            let size = usize::from_str_radix(size_line.trim(), 16).unwrap_or(0);
            if size == 0 {
                break;
            }
            let Some(chunk) = tail.get(..size) else {
                break;
            };
            decoded.push_str(chunk);
            let Some(next) = tail.get(size + 2..) else {
                break;
            };
            rest = next;
        }
        decoded
    }

    /// The JSON value of the response, whether it arrived as one JSON object
    /// or as the final event of a Streamable HTTP SSE stream.
    fn json(&self) -> Value {
        let body = self.decoded_body();
        if let Ok(value) = serde_json::from_str::<Value>(&body) {
            return value;
        }
        for event in body.split("\n\n") {
            let mut data = String::new();
            for line in event.lines() {
                if let Some(rest) = line.strip_prefix("data:") {
                    if !data.is_empty() {
                        data.push('\n');
                    }
                    data.push_str(rest.trim_start());
                }
            }
            if let Ok(value) = serde_json::from_str::<Value>(&data) {
                return value;
            }
        }
        Value::Null
    }
}

async fn request(
    addr: SocketAddr,
    method: &str,
    headers: &[(&str, String)],
    body: &str,
) -> HttpResponse {
    request_to(addr, PATH, method, headers, body).await
}

async fn request_to(
    addr: SocketAddr,
    target: &str,
    method: &str,
    headers: &[(&str, String)],
    body: &str,
) -> HttpResponse {
    request_with_host(addr, "127.0.0.1", target, method, headers, body).await
}

/// One raw HTTP request carrying an explicit `Host` authority (#4588), so the
/// transport's Host allowlist can be proven at the real HTTP boundary.
async fn request_with_host(
    addr: SocketAddr,
    host: &str,
    target: &str,
    method: &str,
    headers: &[(&str, String)],
    body: &str,
) -> HttpResponse {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let mut head = format!(
        "{method} {target} HTTP/1.1\r\nHost: {host}\r\nAccept: application/json, \
         text/event-stream\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await.expect("write head");
    stream.write_all(body.as_bytes()).await.expect("write body");
    // A response that arrives before the request body is consumed may be
    // followed by a TCP reset; the response bytes are what this client needs.
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw).await;
    assert!(!raw.is_empty(), "the server closed without a response");
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n").expect("a complete response");
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse().ok())
        .expect("status");
    let headers = lines
        .filter_map(|line| {
            line.split_once(':')
                .map(|(key, value)| (key.trim().to_string(), value.trim().to_string()))
        })
        .collect();
    HttpResponse {
        status,
        headers,
        body: body.to_string(),
    }
}

fn auth() -> Vec<(&'static str, String)> {
    vec![("Authorization", format!("Bearer {TOKEN}"))]
}

fn with_auth(mut headers: Vec<(&'static str, String)>) -> Vec<(&'static str, String)> {
    headers.extend(auth());
    headers
}

fn modern_meta(version: &str) -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": version,
        "io.modelcontextprotocol/clientInfo": { "name": "raw-test", "version": "1" },
        "io.modelcontextprotocol/clientCapabilities": {},
    })
}

fn modern_headers() -> Vec<(&'static str, String)> {
    vec![
        ("MCP-Protocol-Version", MODERN.to_string()),
        ("Mcp-Method", "tools/list".to_string()),
    ]
}

async fn modern(addr: SocketAddr, method: &str, params: Value, name: Option<&str>) -> HttpResponse {
    let mut headers = vec![
        ("MCP-Protocol-Version", MODERN.to_string()),
        ("Mcp-Method", method.to_string()),
    ];
    if let Some(name) = name {
        headers.push(("Mcp-Name", name.to_string()));
    }
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    });
    request(addr, "POST", &with_auth(headers), &body.to_string()).await
}

fn tool_call_params(name: &str, arguments: Value) -> Value {
    json!({
        "name": name,
        "arguments": arguments,
        "_meta": modern_meta(MODERN),
    })
}

fn text_of(result: &Value) -> Value {
    let text = result["content"][0]["text"]
        .as_str()
        .expect("text tool content");
    serde_json::from_str(text).expect("tool text is JSON")
}

#[tokio::test]
async fn modern_discover_reports_both_versions_and_the_server_identity() {
    let harness = start(Arc::default()).await;
    let response = modern(
        harness.addr,
        "server/discover",
        json!({ "_meta": modern_meta(MODERN) }),
        None,
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body);
    let result = &response.json()["result"];
    let versions = result["supportedVersions"]
        .as_array()
        .expect("supportedVersions");
    assert!(versions.contains(&json!(MODERN)));
    assert!(versions.contains(&json!(LEGACY)));
    assert_eq!(
        result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "nession"
    );
    assert!(result["capabilities"]["tools"].is_object());
    assert_eq!(
        result["capabilities"]["tools"]["listChanged"],
        json!(true),
        "server/discover must advertise tools.listChanged=true (#5542)"
    );
}

#[tokio::test]
async fn legacy_initialize_advertises_tools_list_changed() {
    let harness = start(Arc::default()).await;
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": LEGACY,
            "capabilities": {},
            "clientInfo": { "name": "test-client", "version": "1.0" }
        }
    });
    let response = request(
        harness.addr,
        "POST",
        &with_auth(Vec::new()),
        &body.to_string(),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body);
    let result = &response.json()["result"];
    assert_eq!(result["protocolVersion"], LEGACY);
    assert_eq!(
        result["capabilities"]["tools"]["listChanged"],
        json!(true),
        "legacy initialize must advertise tools.listChanged=true (#5542)"
    );
}

#[tokio::test]
async fn modern_stateless_requests_need_no_initialize_and_advertise_tools() {
    let harness = start(Arc::default()).await;
    let response = modern(
        harness.addr,
        "tools/list",
        json!({ "_meta": modern_meta(MODERN) }),
        None,
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert!(
        response.header("mcp-session-id").is_none(),
        "2026-07-28 must not mint a session"
    );
    let json = response.json();
    let tools = json["result"]["tools"].as_array().expect("tools");
    let names: Vec<_> = tools
        .iter()
        .map(|tool| tool["name"].as_str().expect("name"))
        .collect();
    assert_eq!(
        names,
        vec![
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
        ]
    );
    // Modern cache semantics are part of the advertised result, not optional
    // extras on this version.
    assert!(json["result"]["ttlMs"].as_u64().is_some());
    assert_eq!(json["result"]["cacheScope"], "private");
}

#[tokio::test]
async fn modern_tool_calls_reach_the_semantic_backend() {
    let harness = start(Arc::default()).await;
    let agents = modern(
        harness.addr,
        "tools/call",
        tool_call_params("nession_server_list_agents", json!({})),
        Some("nession_server_list_agents"),
    )
    .await;
    assert_eq!(agents.status, 200, "{}", agents.body);
    let result = &agents.json()["result"];
    assert_eq!(result["isError"], false);
    assert_eq!(text_of(result)["agents"][0]["agent_id"], "agent-1");

    let env_list = modern(
        harness.addr,
        "tools/call",
        tool_call_params("nession_server_env_list", json!({})),
        Some("nession_server_env_list"),
    )
    .await;
    assert_eq!(env_list.status, 200, "{}", env_list.body);
    assert_eq!(env_list.json()["result"]["isError"], false);

    let binding_get = modern(
        harness.addr,
        "tools/call",
        tool_call_params(
            "nession_server_session_env_binding_get",
            json!({ "session_id": "agent-1:work" }),
        ),
        Some("nession_server_session_env_binding_get"),
    )
    .await;
    assert_eq!(binding_get.status, 200, "{}", binding_get.body);
    assert_eq!(binding_get.json()["result"]["isError"], false);

    let binding_set = modern(
        harness.addr,
        "tools/call",
        tool_call_params(
            "nession_server_session_env_binding_set",
            json!({
                "session_id": "agent-1:work",
                "expected_revision": 3,
                "profiles": [{ "name": "common.env" }]
            }),
        ),
        Some("nession_server_session_env_binding_set"),
    )
    .await;
    assert_eq!(binding_set.status, 200, "{}", binding_set.body);
    assert_eq!(binding_set.json()["result"]["isError"], false);

    let binding_reapply = modern(
        harness.addr,
        "tools/call",
        tool_call_params(
            "nession_server_session_env_binding_reapply",
            json!({ "session_id": "agent-1:work", "expected_revision": 4 }),
        ),
        Some("nession_server_session_env_binding_reapply"),
    )
    .await;
    assert_eq!(binding_reapply.status, 200, "{}", binding_reapply.body);
    assert_eq!(binding_reapply.json()["result"]["isError"], false);

    // A version-aware mutation without its required revision is a tool-level
    // argument error and never reaches the backend.
    let missing_revision = modern(
        harness.addr,
        "tools/call",
        tool_call_params(
            "nession_server_session_env_binding_set",
            json!({ "session_id": "agent-1:work", "profiles": [] }),
        ),
        Some("nession_server_session_env_binding_set"),
    )
    .await;
    assert_eq!(missing_revision.status, 200, "{}", missing_revision.body);
    assert_eq!(missing_revision.json()["result"]["isError"], true);

    let created = modern(
        harness.addr,
        "tools/call",
        tool_call_params(
            "nession_session_create",
            json!({
                "scope": {"kind": "standalone", "reason": "isolated integration fixture"},
                "attempt_id": uuid::Uuid::new_v4().to_string(),
                "agent_id": "agent-1",
                "name": "work",
                "target": {"kind":"existing","working_dir":"/tmp"}
            }),
        ),
        Some("nession_session_create"),
    )
    .await;
    assert_eq!(created.status, 200, "{}", created.body);
    assert_eq!(created.json()["result"]["isError"], false);

    assert_eq!(
        harness.recorder.calls(),
        vec![
            "cluster.list_agents".to_string(),
            "cluster.env_list".to_string(),
            "cluster.session_env_binding_get:agent-1:work".to_string(),
            "cluster.session_env_binding_set:agent-1:work:3:1".to_string(),
            "cluster.session_env_binding_reapply:agent-1:work:4".to_string(),
            "cluster.create_project_session:agent-1:work:none".to_string(),
        ]
    );
}

#[tokio::test]
async fn invalid_and_unknown_tool_calls_are_tool_errors_not_transport_errors() {
    let harness = start(Arc::default()).await;
    for retired in ["nession_server_get_info", "nession_agent_create_session"] {
        let retired_resp = modern(
            harness.addr,
            "tools/call",
            tool_call_params(retired, json!({"agent_id":"agent-1","name":"old-client"})),
            Some(retired),
        )
        .await;
        assert_eq!(retired_resp.status, 200, "{}", retired_resp.body);
        let result = retired_resp.json()["result"].clone();
        assert_eq!(result["isError"], true, "{retired}: {result}");
        assert!(result.get("structuredContent").is_none(), "{retired}");
        let err_json: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().expect("error text"))
                .expect("JSON error");
        assert_eq!(err_json["error"]["kind"], "unsupported", "{retired}");
        assert_eq!(err_json["error"]["reason"], "tool_retired", "{retired}");
        let hints = result["_meta"]["nession/hints"]
            .as_array()
            .expect("hints array");
        assert_eq!(hints[0]["kind"], "retirement");
        assert_eq!(hints[0]["code"], "tool_retired");
        assert_eq!(hints[0]["subject"], retired);
    }

    let unknown = modern(
        harness.addr,
        "tools/call",
        tool_call_params("nession_does_not_exist", json!({})),
        Some("nession_does_not_exist"),
    )
    .await;
    assert_eq!(unknown.status, 200, "{}", unknown.body);
    let unknown_result = unknown.json()["result"].clone();
    assert_eq!(unknown_result["isError"], true);
    assert!(unknown_result["content"][0]["text"]
        .as_str()
        .expect("error")
        .contains("unknown tool"));

    let empty_agent = modern(
        harness.addr,
        "tools/call",
        tool_call_params("nession_agent_list_sessions", json!({ "agent_id": "" })),
        Some("nession_agent_list_sessions"),
    )
    .await;
    assert_eq!(empty_agent.status, 200, "{}", empty_agent.body);
    assert_eq!(empty_agent.json()["result"]["isError"], true);
    assert!(harness.recorder.calls().is_empty());
}

#[tokio::test]
async fn app_tools_reject_account_selectors_and_other_unknown_business_arguments() {
    let harness = start(Arc::default()).await;
    for (name, arguments) in [
        ("nession_server_list_agents", json!({})),
        (
            "nession_agent_list_sessions",
            json!({ "agent_id": "agent-1" }),
        ),
        (
            "nession_agent_session_capture",
            json!({ "agent_id": "agent-1", "name": "work", "expected_instance_id": "instance-1" }),
        ),
    ] {
        for field in ["link_id", "unexpected_parameter"] {
            let mut invalid = arguments.clone();
            invalid[field] = json!("not-a-business-argument");
            let response = modern(
                harness.addr,
                "tools/call",
                tool_call_params(name, invalid),
                Some(name),
            )
            .await;
            assert_eq!(response.status, 200, "{}", response.body);
            let result = &response.json()["result"];
            assert_eq!(result["isError"], true, "{name}: {result}");
            let error = text_of(result);
            assert_eq!(error["error"]["kind"], "invalid_argument");
            let message = error["error"]["message"].as_str().expect("error message");
            assert!(message.contains(field), "{name}: {message}");
            assert!(result.get("structuredContent").is_none());
        }
    }
    assert!(harness.recorder.calls().is_empty());
}

#[tokio::test]
async fn every_successful_tool_call_returns_declared_structured_content() {
    let harness = start(Arc::default()).await;
    let list = modern(
        harness.addr,
        "tools/list",
        json!({ "_meta": modern_meta(MODERN) }),
        None,
    )
    .await;
    let tools = list.json()["result"]["tools"]
        .as_array()
        .expect("tools")
        .clone();
    assert_eq!(tools.len(), 60);
    let calls = [
        ("nession_server_list_agents", json!({})),
        ("nession_server_project_list", json!({})),
        (
            "nession_server_project_get",
            json!({ "project_id": "project-123e4567-e89b-42d3-a456-426614174000" }),
        ),
        (
            "nession_server_project_session_list",
            json!({ "project_id": "project-123e4567-e89b-42d3-a456-426614174000" }),
        ),
        (
            "nession_session_create",
            json!({
                "scope": {"kind": "project", "project_id": "project-123e4567-e89b-42d3-a456-426614174000"},
            "attempt_id": uuid::Uuid::new_v4().to_string(),
                "agent_id": "agent-1",
                "name": "dev",
                "target": { "kind": "existing", "working_dir": "/srv/project" }
            }),
        ),
        ("nession_server_env_list", json!({})),
        ("nession_server_env_get", json!({ "name": "prod.env" })),
        (
            "nession_server_env_write",
            json!({ "name": "prod.env", "content": "A=1" }),
        ),
        ("nession_server_env_delete", json!({ "name": "prod.env" })),
        (
            "nession_server_session_env_binding_get",
            json!({ "session_id": "agent-1:dev" }),
        ),
        (
            "nession_server_session_env_binding_set",
            json!({
                "session_id": "agent-1:dev",
                "expected_revision": 0,
                "profiles": []
            }),
        ),
        (
            "nession_server_session_env_binding_reapply",
            json!({ "session_id": "agent-1:dev", "expected_revision": 0 }),
        ),
        (
            "nession_agent_list_sessions",
            json!({ "agent_id": "agent-1" }),
        ),
        (
            "nession_agent_kill_session",
            json!({
                "agent_id": "agent-1",
                "name": "dev",
                "expected_instance_id": "instance-a"
            }),
        ),
        (
            "nession_agent_session_capture",
            json!({
                "agent_id": "agent-1",
                "name": "dev",
                "expected_instance_id": "instance-a"
            }),
        ),
        (
            "nession_agent_session_input",
            json!({
                "agent_id": "agent-1",
                "name": "dev",
                "expected_instance_id": "instance-a",
                "actions": [{ "type": "text", "text": "hello" }]
            }),
        ),
        (
            "nession_agent_get_session_metadata",
            json!({ "agent_id": "agent-1", "name": "dev" }),
        ),
        (
            "nession_agent_update_session_metadata",
            json!({
                "agent_id": "agent-1",
                "name": "dev",
                "expected_instance_id": "instance-a",
                "expected_revision": 0,
                "patch": { "description": "Next step" }
            }),
        ),
        ("nession_server_image_list", json!({})),
        (
            "nession_server_image_list",
            json!({ "image_ref": "bestnathan/nession-toolchain:jq-1.8.1" }),
        ),
        (
            "nession_server_image_pull",
            json!({ "oci_ref": "ghcr.io/bestnathan/nession-toolchain:latest" }),
        ),
        ("nession_server_image_pull_policy_get", json!({})),
        (
            "nession_agent_mount",
            json!({
                "owner_type": "agent",
                "agent_id": "agent-1",
                "image_digest": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                "alias": "demo",
                "request_id": "req-mount-1"
            }),
        ),
        (
            "nession_agent_mounts",
            json!({
                "owner_type": "agent",
                "agent_id": "agent-1"
            }),
        ),
        (
            "nession_agent_unmount",
            json!({
                "owner_type": "agent",
                "agent_id": "agent-1",
                "binding_id": "binding-1"
            }),
        ),
    ];
    for (name, arguments) in calls {
        let response = modern(
            harness.addr,
            "tools/call",
            tool_call_params(name, arguments),
            Some(name),
        )
        .await;
        assert_eq!(response.status, 200, "{name}: {}", response.body);
        let result = &response.json()["result"];
        assert_eq!(result["isError"], false, "{name}: {result}");
        let structured = result
            .get("structuredContent")
            .and_then(Value::as_object)
            .unwrap_or_else(|| panic!("{name} returned no structuredContent: {result}"));
        let text = text_of(result);
        assert_eq!(
            Value::Object(structured.clone()),
            text,
            "{name}: content text must faithfully represent structuredContent"
        );
        let tool = tools
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap_or_else(|| panic!("{name} is advertised"));
        assert_eq!(tool["outputSchema"]["type"], "object", "{name}");
        let declared = tool["outputSchema"]["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("{name} advertises no output properties"));
        for key in structured.keys() {
            assert!(
                declared.contains_key(key),
                "{name} returned undeclared structured field `{key}`"
            );
        }
        let no_required = Vec::new();
        for key in tool["outputSchema"]["required"]
            .as_array()
            .unwrap_or(&no_required)
            .clone()
        {
            let key = key.as_str().expect("required name");
            assert!(
                structured.contains_key(key),
                "{name} omitted declared required field `{key}`"
            );
        }
        if name == "nession_agent_mounts" {
            assert_eq!(structured["mount_runtime_ready"], json!(false));
            assert_eq!(
                structured["mount_runtime_reason"],
                json!("erofsfuse is not executable")
            );
            assert_eq!(structured["mount_runtime_missing"], json!(["erofsfuse"]));
        }
    }
}

#[tokio::test]
async fn a_refused_argument_result_carries_no_structured_content() {
    let harness = start(Arc::default()).await;
    let refused = modern(
        harness.addr,
        "tools/call",
        tool_call_params(
            "nession_agent_list_sessions",
            json!({ "agentId": "agent-1" }),
        ),
        Some("nession_agent_list_sessions"),
    )
    .await;
    assert_eq!(refused.status, 200, "{}", refused.body);
    let result = &refused.json()["result"];
    assert_eq!(result["isError"], true);
    assert_eq!(
        result.get("structuredContent"),
        None,
        "an error result must not masquerade as a conforming success output"
    );
}

#[tokio::test]
async fn a_metadata_conflict_refusal_carries_no_structured_content() {
    let recorder = Arc::new(Recorder::default());
    recorder.set_metadata_reply(json!({
        "success": false,
        "error": "expected instance instance-a, current instance instance-b",
        "error_kind": "conflict",
        "metadata": null
    }));
    let harness = start(Arc::clone(&recorder)).await;
    let refused = modern(
        harness.addr,
        "tools/call",
        tool_call_params(
            "nession_agent_update_session_metadata",
            json!({
                "agent_id": "agent-1",
                "name": "dev",
                "expected_instance_id": "instance-a",
                "expected_revision": 4,
                "patch": { "description": "Next step" }
            }),
        ),
        Some("nession_agent_update_session_metadata"),
    )
    .await;
    assert_eq!(refused.status, 200, "{}", refused.body);
    let result = &refused.json()["result"];
    assert_eq!(result["isError"], true);
    assert!(
        result.get("structuredContent").is_none(),
        "an owner refusal must not masquerade as a conforming success output"
    );
    // The owner's stable kind is what a model can act on.
    assert_eq!(text_of(result)["error"]["kind"], "conflict");
}

#[tokio::test]
async fn a_retired_camel_case_tool_argument_is_refused_by_its_contract_name() {
    let harness = start(Arc::default()).await;
    let refused = modern(
        harness.addr,
        "tools/call",
        tool_call_params(
            "nession_agent_list_sessions",
            json!({ "agentId": "agent-1" }),
        ),
        Some("nession_agent_list_sessions"),
    )
    .await;
    assert_eq!(refused.status, 200, "{}", refused.body);
    let result = &refused.json()["result"];
    assert_eq!(result["isError"], true);
    let text = result["content"][0]["text"].as_str().expect("text content");
    // #3371: Nession's own argument spelling is `agent_id`; the typed Tool
    // contract refuses the retired camelCase form instead of ignoring it.
    assert!(
        text.contains("agent_id"),
        "the refusal must name the argument: {text}"
    );
    assert!(harness.recorder.calls().is_empty());
}

#[tokio::test]
async fn a_modern_request_without_standard_headers_is_a_header_mismatch() {
    let harness = start(Arc::default()).await;
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/list",
        "params": { "_meta": modern_meta(MODERN) },
    });
    let missing_method = request(
        harness.addr,
        "POST",
        &with_auth(vec![("MCP-Protocol-Version", MODERN.to_string())]),
        &body.to_string(),
    )
    .await;
    assert_eq!(missing_method.status, 400, "{}", missing_method.body);
    assert_eq!(missing_method.json()["error"]["code"], -32020);

    let missing_version = request(
        harness.addr,
        "POST",
        &with_auth(vec![("Mcp-Method", "tools/list".to_string())]),
        &body.to_string(),
    )
    .await;
    assert_eq!(missing_version.status, 400, "{}", missing_version.body);
    assert_eq!(missing_version.json()["error"]["code"], -32020);

    let mismatch = modern(
        harness.addr,
        "tools/call",
        tool_call_params("nession_server_list_agents", json!({})),
        Some("nession_agent_kill_session"),
    )
    .await;
    assert_eq!(mismatch.status, 400, "{}", mismatch.body);
    assert_eq!(mismatch.json()["error"]["code"], -32020);
}

#[tokio::test]
async fn an_unsupported_version_lists_the_supported_versions() {
    let harness = start(Arc::default()).await;
    // Header and body must agree before version support is judged; otherwise
    // the transport correctly reports a header mismatch instead.
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/list",
        "params": { "_meta": modern_meta("1900-01-01") },
    });
    let headers = with_auth(vec![
        ("MCP-Protocol-Version", "1900-01-01".to_string()),
        ("Mcp-Method", "tools/list".to_string()),
    ]);
    let response = request(harness.addr, "POST", &headers, &body.to_string()).await;
    assert_eq!(response.status, 400, "{}", response.body);
    let error = &response.json()["error"];
    assert_eq!(error["code"], -32022, "{error}");
    let supported = error["data"]["supported"]
        .as_array()
        .expect("supported list");
    assert!(supported.contains(&json!(MODERN)));
    assert!(supported.contains(&json!(LEGACY)));
}

#[tokio::test]
async fn the_legacy_initialize_lifecycle_still_works() {
    let harness = start(Arc::default()).await;
    let initialize = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": LEGACY,
            "capabilities": {},
            "clientInfo": { "name": "legacy-test", "version": "1" }
        }
    });
    let response = request(
        harness.addr,
        "POST",
        &with_auth(Vec::new()),
        &initialize.to_string(),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(
        response.json()["result"]["protocolVersion"],
        LEGACY,
        "body: {}",
        response.body
    );
    let session = response
        .header("mcp-session-id")
        .expect("legacy session")
        .to_string();

    let initialized = request(
        harness.addr,
        "POST",
        &with_auth(vec![("Mcp-Session-Id", session.clone())]),
        &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
    )
    .await;
    assert_eq!(initialized.status, 202, "{}", initialized.body);

    let list = request(
        harness.addr,
        "POST",
        &with_auth(vec![("Mcp-Session-Id", session.clone())]),
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }).to_string(),
    )
    .await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert_eq!(
        list.json()["result"]["tools"]
            .as_array()
            .expect("tools")
            .len(),
        60
    );

    let call = request(
        harness.addr,
        "POST",
        &with_auth(vec![("Mcp-Session-Id", session.clone())]),
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "nession_agent_list_sessions",
                "arguments": { "agent_id": "agent-1" }
            }
        })
        .to_string(),
    )
    .await;
    assert_eq!(call.status, 200, "{}", call.body);
    assert_eq!(call.json()["result"]["isError"], false);

    let delete = request(
        harness.addr,
        "DELETE",
        &with_auth(vec![("Mcp-Session-Id", session.clone())]),
        "",
    )
    .await;
    assert!(delete.status < 300, "DELETE returned {}", delete.status);
    let after = request(
        harness.addr,
        "POST",
        &with_auth(vec![("Mcp-Session-Id", session)]),
        &json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/list" }).to_string(),
    )
    .await;
    assert_eq!(after.status, 404, "{}", after.body);
}

#[tokio::test]
async fn auth_and_path_fail_closed() {
    let harness = start(Arc::default()).await;
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string();
    let anonymous = request(harness.addr, "POST", &[], &body).await;
    assert_eq!(anonymous.status, 401);
    assert_eq!(anonymous.header("www-authenticate"), Some("Bearer"));

    let wrong = request(
        harness.addr,
        "POST",
        &[("Authorization", "Bearer wrong".to_string())],
        &body,
    )
    .await;
    assert_eq!(wrong.status, 401);
    assert!(wrong.body.is_empty(), "a refusal must not leak detail");

    // A valid token on a different path is not an MCP endpoint.
    let elsewhere = request_to(harness.addr, "/ws", "POST", &with_auth(Vec::new()), &body).await;
    assert_eq!(elsewhere.status, 404);
}

#[tokio::test]
async fn a_present_origin_is_refused_by_default() {
    let harness = start(Arc::default()).await;
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/list",
        "params": { "_meta": modern_meta(MODERN) },
    });
    let mut headers = modern_headers();
    headers.push(("Origin", "https://evil.example".to_string()));
    let response = request(harness.addr, "POST", &with_auth(headers), &body.to_string()).await;
    assert_eq!(response.status, 403, "{}", response.body);
}

// ── Canonical MCP Host/Origin policy (#4588 SC-02) ──────────────────────────
//
// The standalone MCP Host allowlist already names the canonical single-label
// hosts (staging-mcp-nession / mcp-nession). These tests prove the real HTTP
// boundary accepts exactly those hosts, refuses unauthorized authorities even
// under the canonical suffix, keeps the browser-Origin denial and the exact
// /mcp path, and never widens trust.

/// The staging MCP Host allowlist shape from GitOps mcp.toml (#4588).
fn canonical_mcp_hosts() -> Vec<String> {
    vec![
        "staging-mcp-nession.bestnathan.top".to_string(),
        "mcp-nession.bestnathan.top".to_string(),
        "nession-mcp-staging".to_string(),
        "localhost".to_string(),
        "127.0.0.1".to_string(),
    ]
}

async fn canonical_host_harness() -> Harness {
    start_with(
        Arc::default(),
        Config {
            allowed_hosts: canonical_mcp_hosts(),
            ..Config::default()
        },
    )
    .await
}

#[tokio::test]
async fn canonical_mcp_hosts_are_accepted() {
    let harness = canonical_host_harness().await;
    // Modern stateless discovery needs no prior session, so a 200 here can only
    // be attributed to the Host allowance admitting the canonical authority.
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "server/discover",
        "params": { "_meta": modern_meta(MODERN) },
    })
    .to_string();
    let headers = with_auth(vec![
        ("MCP-Protocol-Version", MODERN.to_string()),
        ("Mcp-Method", "server/discover".to_string()),
    ]);
    for host in [
        "staging-mcp-nession.bestnathan.top",
        "mcp-nession.bestnathan.top",
    ] {
        let response = request_with_host(harness.addr, host, PATH, "POST", &headers, &body).await;
        assert_eq!(response.status, 200, "{host}: {}", response.body);
    }
}

#[tokio::test]
async fn unauthorized_mcp_hosts_are_refused() {
    let harness = canonical_host_harness().await;
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string();
    for host in [
        "evil.bestnathan.top",
        "staging-mcp-nession.bestnathan.top.evil.example",
        "staging.mcp.nession.bestnathan.top",
        "attacker.example",
    ] {
        let response = request_with_host(
            harness.addr,
            host,
            PATH,
            "POST",
            &with_auth(Vec::new()),
            &body,
        )
        .await;
        assert_eq!(response.status, 403, "{host}: {}", response.body);
    }
}

#[tokio::test]
async fn a_browser_origin_is_refused_even_on_a_canonical_mcp_host() {
    let harness = canonical_host_harness().await;
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string();
    let headers = with_auth(vec![(
        "Origin",
        "https://staging-ui-nession.bestnathan.top".to_string(),
    )]);
    let response = request_with_host(
        harness.addr,
        "staging-mcp-nession.bestnathan.top",
        PATH,
        "POST",
        &headers,
        &body,
    )
    .await;
    assert_eq!(response.status, 403, "{}", response.body);
}

#[tokio::test]
async fn the_exact_mcp_path_is_preserved_on_a_canonical_host() {
    let harness = canonical_host_harness().await;
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string();
    for target in ["/", "/mcp/", "/ws"] {
        let response = request_with_host(
            harness.addr,
            "staging-mcp-nession.bestnathan.top",
            target,
            "POST",
            &with_auth(Vec::new()),
            &body,
        )
        .await;
        assert_eq!(response.status, 404, "{target}: {}", response.body);
    }
}

#[tokio::test]
async fn a_slow_tool_call_times_out_as_a_tool_error() {
    let recorder = Arc::new(Recorder::default());
    let cluster: Arc<dyn ClusterBackend> = recorder.clone();
    let service = Arc::new(
        McpService::new(
            ServiceConfig {
                tool_timeout: Duration::from_millis(50),
                ..ServiceConfig::new(TOKEN)
            },
            cluster,
            Arc::new(SlowNode),
        )
        .expect("service"),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("address");
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let service = Arc::clone(&service);
            tokio::spawn(async move {
                if let Ok(Sniffed::Http { stream, .. }) =
                    http::sniff(stream, http::DEFAULT_IO_TIMEOUT).await
                {
                    let _ = service.serve(stream).await;
                }
            });
        }
    });

    let response = modern(
        addr,
        "tools/call",
        tool_call_params(
            "nession_agent_list_sessions",
            json!({ "agent_id": "agent-1" }),
        ),
        Some("nession_agent_list_sessions"),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.body);
    let result = &response.json()["result"];
    assert_eq!(result["isError"], true);
    assert!(text_of(result)["error"]["kind"] == "timeout", "{}", result);
}

/// A valid request whose head and body must survive replay byte for byte.
const REPLAY_REQUEST: &[u8] = b"POST /mcp HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\nhello world";

/// A valid WebSocket upgrade that must survive replay byte for byte.
const REPLAY_UPGRADE: &[u8] = b"GET /ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n";

/// Serves `script` in fixed-size chunks and then stays pending forever.
///
/// A parser that waits for a newline or EOF is observably stuck; the shared
/// counter records how many bytes it pulled from the transport, so a test can
/// assert that the oversized line was not drained.
struct ScriptedReader {
    script: Vec<u8>,
    served: usize,
    chunk: usize,
    pulled: Arc<AtomicUsize>,
}

impl ScriptedReader {
    fn new(script: Vec<u8>, chunk: usize) -> (Self, Arc<AtomicUsize>) {
        let pulled = Arc::new(AtomicUsize::new(0));
        (
            Self {
                script,
                served: 0,
                chunk,
                pulled: Arc::clone(&pulled),
            },
            pulled,
        )
    }
}

impl AsyncRead for ScriptedReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.served >= self.script.len() {
            return Poll::Pending;
        }
        let end = self
            .served
            .saturating_add(self.chunk)
            .min(self.script.len());
        let available = self.script.get(self.served..end).unwrap_or(&[]);
        let take = available.len().min(buf.remaining());
        let chunk = available.get(..take).unwrap_or(&[]);
        buf.put_slice(chunk);
        self.served = self.served.saturating_add(take);
        self.pulled.store(self.served, Ordering::SeqCst);
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn an_unterminated_request_line_is_refused_within_the_head_budget() {
    const CHUNK: usize = 512;
    let budget = http::MAX_HEADER_BYTES;
    let (reader, pulled) = ScriptedReader::new(vec![b'G'; budget * 4], CHUNK);

    let outcome = tokio::time::timeout(
        Duration::from_secs(2),
        http::sniff(reader, Duration::from_secs(60)),
    )
    .await
    .expect("an oversized unterminated line must not wait for LF or EOF");

    assert!(
        matches!(outcome, Err(http::HttpError::HeaderTooLarge)),
        "the unterminated request line must be refused as too large"
    );
    let pulled = pulled.load(Ordering::SeqCst);
    assert!(
        pulled <= budget + CHUNK,
        "the parser pulled {pulled} bytes for a {budget}-byte head budget"
    );
}

#[tokio::test]
async fn an_unterminated_header_line_is_refused_within_the_head_budget() {
    const CHUNK: usize = 512;
    let budget = http::MAX_HEADER_BYTES;
    let mut script = b"GET /ws HTTP/1.1\r\nHost: localhost\r\nX-Fill: ".to_vec();
    script.resize(script.len() + budget * 2, b'x');
    let (reader, pulled) = ScriptedReader::new(script, CHUNK);

    let outcome = tokio::time::timeout(
        Duration::from_secs(2),
        http::sniff(reader, Duration::from_secs(60)),
    )
    .await
    .expect("an oversized unterminated line must not wait for LF or EOF");

    assert!(
        matches!(outcome, Err(http::HttpError::HeaderTooLarge)),
        "the unterminated header line must be refused as too large"
    );
    let pulled = pulled.load(Ordering::SeqCst);
    assert!(
        pulled <= budget + CHUNK,
        "the parser pulled {pulled} bytes for a {budget}-byte head budget"
    );
}

#[tokio::test]
async fn a_head_exactly_at_the_budget_is_accepted() {
    let budget = http::MAX_HEADER_BYTES;
    let prefix = b"GET /ws HTTP/1.1\r\nHost: localhost\r\nX-Pad: ";
    let suffix = b"\r\n\r\n";
    let pad = budget - prefix.len() - suffix.len();
    let mut request = prefix.to_vec();
    request.resize(request.len() + pad, b'p');
    request.extend_from_slice(suffix);
    assert_eq!(request.len(), budget);

    let (mut writer, reader) = tokio::io::duplex(budget * 2);
    writer
        .write_all(&request)
        .await
        .expect("write an at-the-limit request");
    let sniffed = http::sniff(reader, http::DEFAULT_IO_TIMEOUT)
        .await
        .expect("a head exactly at the budget is valid");
    drop(writer);

    let Sniffed::Http { mut stream, .. } = sniffed else {
        panic!("expected an HTTP request");
    };
    let mut replay = Vec::new();
    stream.read_to_end(&mut replay).await.expect("read replay");
    assert_eq!(replay, request);
}

#[tokio::test]
async fn a_malformed_header_fails_closed() {
    let (mut writer, reader) = tokio::io::duplex(128);
    writer
        .write_all(b"GET /ws HTTP/1.1\r\nHost: localhost\r\nMissing-Colon\r\n\r\n")
        .await
        .expect("write a malformed request");
    drop(writer);

    let outcome = http::sniff(reader, http::DEFAULT_IO_TIMEOUT).await;
    assert!(
        matches!(outcome, Err(http::HttpError::BadRequest(_))),
        "a header line without a colon must be refused"
    );
}

#[tokio::test]
async fn a_fragmented_request_replays_every_byte() {
    let (mut writer, reader) = tokio::io::duplex(64);
    let writer_task = tokio::spawn(async move {
        for fragment in REPLAY_REQUEST.chunks(5) {
            writer.write_all(fragment).await.expect("write fragment");
            tokio::task::yield_now().await;
        }
    });

    let sniffed = http::sniff(reader, http::DEFAULT_IO_TIMEOUT)
        .await
        .expect("a valid request must classify");
    let Sniffed::Http { head, mut stream } = sniffed else {
        panic!("expected an HTTP request");
    };
    assert_eq!(head.method, "POST");
    assert_eq!(head.path(), "/mcp");
    assert_eq!(head.header("content-length"), Some("11"));

    let mut replay = Vec::new();
    stream.read_to_end(&mut replay).await.expect("read replay");
    assert_eq!(replay, REPLAY_REQUEST);
    writer_task.await.expect("writer task");
}

#[tokio::test]
async fn a_request_buffered_with_its_body_replays_every_byte() {
    let (mut writer, reader) = tokio::io::duplex(256);
    writer
        .write_all(REPLAY_REQUEST)
        .await
        .expect("write the request and body together");
    let sniffed = http::sniff(reader, http::DEFAULT_IO_TIMEOUT)
        .await
        .expect("a valid request must classify");
    drop(writer);

    let Sniffed::Http { mut stream, .. } = sniffed else {
        panic!("expected an HTTP request");
    };
    let mut replay = Vec::new();
    stream.read_to_end(&mut replay).await.expect("read replay");
    assert_eq!(replay, REPLAY_REQUEST);
}

#[tokio::test]
async fn a_fragmented_websocket_upgrade_replays_every_byte() {
    let (mut writer, reader) = tokio::io::duplex(64);
    let writer_task = tokio::spawn(async move {
        for fragment in REPLAY_UPGRADE.chunks(7) {
            writer.write_all(fragment).await.expect("write fragment");
            tokio::task::yield_now().await;
        }
    });

    let sniffed = http::sniff(reader, http::DEFAULT_IO_TIMEOUT)
        .await
        .expect("a valid upgrade must classify");
    let Sniffed::WebSocket { mut stream } = sniffed else {
        panic!("expected a WebSocket upgrade");
    };
    let mut replay = Vec::new();
    stream.read_to_end(&mut replay).await.expect("read replay");
    assert_eq!(replay, REPLAY_UPGRADE);
    writer_task.await.expect("writer task");
}

fn client_config(addr: SocketAddr) -> StreamableHttpClientTransportConfig {
    StreamableHttpClientTransportConfig::with_uri(format!("http://{addr}{PATH}")).auth_header(TOKEN)
}

#[tokio::test]
async fn the_official_client_negotiates_modern_protocol_without_initialize() {
    let harness = start(Arc::default()).await;
    let running = ()
        .serve_with_lifecycle(
            StreamableHttpClientTransport::from_config(client_config(harness.addr)),
            ClientLifecycleMode::Discover {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
            },
        )
        .await
        .expect("modern official client");
    let info = running.peer_info().expect("peer info");
    assert_eq!(info.protocol_version, ProtocolVersion::V_2026_07_28);

    let tools = running.list_tools(None).await.expect("tools/list");
    assert_eq!(tools.tools.len(), 60);

    let result = running
        .call_tool(CallToolRequestParams::new("nession_server_list_agents"))
        .await
        .expect("tools/call");
    assert_ne!(result.is_error, Some(true));
    let text = match result.content.first().expect("content") {
        ContentBlock::Text(text) => text.text.clone(),
        other => panic!("unexpected content {other:?}"),
    };
    let reply: Value = serde_json::from_str(&text).expect("reply JSON");
    assert_eq!(reply["agents"][0]["agent_id"], "agent-1");

    running.cancel().await.expect("cancel");
}

#[tokio::test]
async fn the_official_client_keeps_the_legacy_lifecycle() {
    let harness = start(Arc::default()).await;
    let running = ()
        .serve_with_lifecycle(
            StreamableHttpClientTransport::from_config(client_config(harness.addr)),
            ClientLifecycleMode::Initialize,
        )
        .await
        .expect("legacy official client");
    let info = running.peer_info().expect("peer info");
    assert_eq!(info.protocol_version, ProtocolVersion::V_2025_03_26);
    assert!(
        info.capabilities.tools.is_some(),
        "the legacy initialize reply advertises tools"
    );

    let tools = running.list_tools(None).await.expect("tools/list");
    assert_eq!(tools.tools.len(), 60);
    let result = running
        .call_tool(
            CallToolRequestParams::new("nession_session_create").with_arguments(
                json!({
                    "scope": {"kind": "standalone", "reason": "isolated integration fixture"},
                    "attempt_id": uuid::Uuid::new_v4().to_string(),
                    "agent_id": "agent-1",
                    "name": "legacy-work"
                })
                .as_object()
                .expect("arguments")
                .clone(),
            ),
        )
        .await
        .expect("tools/call");
    assert_ne!(result.is_error, Some(true));
    assert!(harness
        .recorder
        .calls()
        .contains(&"cluster.create_project_session:agent-1:legacy-work:none".to_string()));

    running.cancel().await.expect("cancel");
}

#[test]
fn supported_versions_are_exactly_the_claimed_pair() {
    assert_eq!(
        nession_mcp::protocol::SUPPORTED_PROTOCOL_VERSIONS,
        &[MODERN, LEGACY]
    );
}

#[tokio::test]
async fn mcp_apps_packaged_descriptors_and_resources_preserve_original_tools() {
    let harness = start(Arc::default()).await;
    let plain = modern(
        harness.addr,
        "tools/list",
        json!({"_meta": modern_meta(MODERN)}),
        None,
    )
    .await
    .json();
    let tools = plain["result"]["tools"].as_array().expect("tool inventory");
    for tool in tools {
        for field in [
            "readOnlyHint",
            "destructiveHint",
            "idempotentHint",
            "openWorldHint",
        ] {
            assert!(
                tool["annotations"][field].is_boolean(),
                "{} lacks {field}",
                tool["name"]
            );
        }
        assert!(tool["_meta"]["ui"].is_null());
    }
    let mut meta = modern_meta(MODERN);
    meta["io.modelcontextprotocol/clientCapabilities"] = json!({"extensions":{"io.modelcontextprotocol/ui":{"mimeTypes":["text/html;profile=mcp-app"]}}});
    let with_ui = modern(harness.addr, "tools/list", json!({"_meta": meta}), None)
        .await
        .json();
    let offered = with_ui["result"]["tools"]
        .as_array()
        .expect("tool inventory");
    assert_eq!(offered.len(), tools.len());
    let mut count = 0;
    for (ordinary, app) in tools.iter().zip(offered) {
        assert_eq!(ordinary["name"], app["name"]);
        assert_eq!(ordinary["inputSchema"], app["inputSchema"]);
        assert_eq!(ordinary["outputSchema"], app["outputSchema"]);
        if let Some(uri) = app["_meta"]["ui"]["resourceUri"].as_str() {
            count += 1;
            assert_eq!(app["annotations"]["readOnlyHint"], true);
            assert_eq!(app["_meta"]["ui"]["visibility"], json!(["model", "app"]));
            let result = modern(
                harness.addr,
                "resources/read",
                json!({"uri": uri, "_meta": meta}),
                Some(uri),
            )
            .await
            .json();
            assert_eq!(
                result["result"]["contents"][0]["mimeType"], "text/html;profile=mcp-app",
                "resource response: {result}"
            );
            let html = result["result"]["contents"][0]["text"]
                .as_str()
                .expect("HTML body");
            assert!(html.starts_with("<!doctype html>"));
            assert!(!html.contains("<script src="));
            let expected = uri.split_once("?sha256=").expect("content address").1;
            use sha2::{Digest, Sha256};
            assert_eq!(format!("{:x}", Sha256::digest(html.as_bytes())), expected);
        }
    }
    let packaged = option_env!("NESSION_MCP_APPS_DIR").is_some();
    assert_eq!(count, if packaged { 3 } else { 0 });
    let invalid = modern(
        harness.addr,
        "resources/read",
        json!({"uri":"ui://nession/missing.html", "_meta":meta}),
        Some("ui://nession/missing.html"),
    )
    .await
    .json();
    assert!(invalid["error"].is_object());
    let mut cursor = None;
    let mut resources = Vec::new();
    loop {
        let mut params = json!({"_meta": meta});
        if let Some(next) = cursor {
            params["cursor"] = Value::String(next);
        }
        let page = modern(harness.addr, "resources/list", params, None)
            .await
            .json();
        resources.extend(
            page["result"]["resources"]
                .as_array()
                .expect("resource page")
                .iter()
                .filter_map(|resource| {
                    resource["uri"]
                        .as_str()
                        .filter(|uri| uri.starts_with("ui://"))
                        .map(str::to_owned)
                }),
        );
        cursor = page["result"]["nextCursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    // The legacy lifecycle may negotiate the UI extension independently of
    // the newer Skills surface. It must not enable Skills for that peer.
    let init = request(harness.addr, "POST", &with_auth(Vec::new()), &json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": LEGACY, "clientInfo": {"name":"apps-host","version":"1"},
            "capabilities": {"extensions":{"io.modelcontextprotocol/ui":{"mimeTypes":["text/html;profile=mcp-app"]}}}}
    }).to_string()).await;
    assert_eq!(init.status, 200);
    let session = init
        .header("mcp-session-id")
        .expect("legacy session")
        .to_string();
    let headers = with_auth(vec![("Mcp-Session-Id", session)]);
    let ready = request(
        harness.addr,
        "POST",
        &headers,
        &json!({
            "jsonrpc":"2.0","method":"notifications/initialized"
        })
        .to_string(),
    )
    .await;
    assert_eq!(ready.status, 202);
    let list = request(
        harness.addr,
        "POST",
        &headers,
        &json!({
            "jsonrpc":"2.0","id":2,"method":"tools/list"
        })
        .to_string(),
    )
    .await
    .json();
    let legacy_apps: Vec<_> = list["result"]["tools"]
        .as_array()
        .expect("legacy tools")
        .iter()
        .filter_map(|tool| tool["_meta"]["ui"]["resourceUri"].as_str())
        .collect();
    assert_eq!(legacy_apps.len(), count);
    if let Some(uri) = legacy_apps.first() {
        let read = request(
            harness.addr,
            "POST",
            &headers,
            &json!({
                "jsonrpc":"2.0","id":3,"method":"resources/read","params":{"uri":uri}
            })
            .to_string(),
        )
        .await
        .json();
        assert_eq!(
            read["result"]["contents"][0]["mimeType"],
            "text/html;profile=mcp-app"
        );
        let anonymous = request(
            harness.addr,
            "POST",
            &[],
            &json!({
                "jsonrpc":"2.0","id":3,"method":"resources/read","params":{"uri":uri}
            })
            .to_string(),
        )
        .await;
        assert_eq!(anonymous.status, 401);
    }
    assert_eq!(resources.len(), if packaged { 7 } else { 0 });
}

fn assert_only_standard_jsonrpc_keys(response: &Value, context: &str) {
    let obj = response.as_object().expect("JSON-RPC response object");
    for key in obj.keys() {
        assert!(
            matches!(key.as_str(), "jsonrpc" | "id" | "result" | "error"),
            "{context}: unexpected non-standard top-level JSON-RPC key `{key}` in {response}"
        );
    }
}

/// `#5677` SC-02/SC-03/SC-04: deprecated alias routes through the exact canonical
/// resolver with zero bypass, emits `_meta["nession/hints"]` + readable text
/// without touching `structuredContent`, exposes `_meta["nession/deprecation"]`
/// and `[DEPRECATED ...]` prefix in `tools/list`, returns `tool_retired` tombstones
/// for retired tools, and adds zero non-standard top-level JSON-RPC keys across
/// both `2026-07-28` and `2025-03-26`.
#[tokio::test]
async fn compatibility_alias_deprecation_metadata_and_retirement_tombstones_dual_era() {
    let harness = start(Arc::default()).await;
    let project_id = "project-123e4567-e89b-42d3-a456-426614174000";

    // Modern 2026-07-28: tools/list
    let modern_list = modern(
        harness.addr,
        "tools/list",
        json!({ "_meta": modern_meta(MODERN) }),
        None,
    )
    .await;
    assert_eq!(modern_list.status, 200);
    let modern_list_json = modern_list.json();
    assert_only_standard_jsonrpc_keys(&modern_list_json, "modern tools/list");
    assert_eq!(
        modern_list_json["result"]["ttlMs"],
        json!(nession_mcp::protocol::TOOLS_LIST_TTL_MS)
    );
    assert_eq!(modern_list_json["result"]["cacheScope"], json!("private"));
    let modern_fp = modern_list_json["result"]["_meta"]["nession/catalogFingerprint"]
        .as_str()
        .expect("modern catalogFingerprint")
        .to_string();
    assert!(modern_fp.starts_with("sha256:"), "{modern_fp}");
    let modern_tools = modern_list_json["result"]["tools"]
        .as_array()
        .expect("tools");
    assert!(
        modern_tools
            .iter()
            .all(|t| t["name"] != "nession_agent_create_session"
                && t["name"] != "nession_claude_get_transcript"),
        "retired tools must never appear in tools/list"
    );
    let deprecated_tool = modern_tools
        .iter()
        .find(|t| t["name"] == "nession_server_project_session_create")
        .expect("deprecated alias must be listed during compatibility window");
    assert!(deprecated_tool["description"]
        .as_str()
        .expect("description")
        .starts_with(
            "[DEPRECATED since 1.6.0; use `nession_session_create`; scheduled removal in 1.11.0]"
        ));
    assert_eq!(
        deprecated_tool["_meta"]["nession/deprecation"]["deprecated"],
        json!(true)
    );
    assert_eq!(
        deprecated_tool["_meta"]["nession/deprecation"]["replacement"],
        json!("nession_session_create")
    );
    assert_eq!(
        deprecated_tool["_meta"]["nession/deprecation"]["since"],
        json!("1.6.0")
    );
    assert_eq!(
        deprecated_tool["_meta"]["nession/deprecation"]["removal_version"],
        json!("1.11.0")
    );
    assert!(deprecated_tool["outputSchema"]["properties"]
        .get("hints")
        .is_none());

    // Modern 2026-07-28: deprecated alias success
    let alias_ok = modern(
        harness.addr,
        "tools/call",
        tool_call_params(
            "nession_server_project_session_create",
            json!({
                "project_id": project_id,
                "agent_id": "agent-1",
                "name": "alias-work",
                "target": { "kind": "existing", "working_dir": "/srv/project" }
            }),
        ),
        Some("nession_server_project_session_create"),
    )
    .await;
    assert_eq!(alias_ok.status, 200);
    let alias_ok_json = alias_ok.json();
    assert_only_standard_jsonrpc_keys(&alias_ok_json, "modern deprecated call success");
    assert_eq!(alias_ok_json["result"]["isError"], json!(false));
    assert_eq!(
        alias_ok_json["result"]["structuredContent"]["session_id"],
        json!("agent-1:alias-work")
    );
    assert_eq!(
        alias_ok_json["result"]["structuredContent"]["project_id"],
        json!(project_id)
    );
    assert!(alias_ok_json["result"]["structuredContent"]
        .get("hints")
        .is_none());
    let ok_hints = alias_ok_json["result"]["_meta"]["nession/hints"]
        .as_array()
        .expect("deprecation hints");
    assert_eq!(ok_hints[0]["kind"], json!("deprecation"));
    assert_eq!(ok_hints[0]["code"], json!("tool_deprecated"));
    assert_eq!(ok_hints[0]["replacement"], json!("nession_session_create"));
    assert_eq!(ok_hints[0]["since"], json!("1.6.0"));
    assert_eq!(ok_hints[0]["removal_version"], json!("1.11.0"));
    let content_blocks = alias_ok_json["result"]["content"]
        .as_array()
        .expect("content blocks");
    assert!(content_blocks.iter().any(|b| b["text"]
        .as_str()
        .is_some_and(|t| t.contains("[DEPRECATION NOTICE]"))));
    assert_eq!(
        harness.recorder.calls(),
        vec![format!(
            "cluster.create_project_session:agent-1:alias-work:{project_id}"
        )]
    );

    // Modern 2026-07-28: deprecated alias zero-bypass refusal
    let alias_bad = modern(
        harness.addr,
        "tools/call",
        tool_call_params(
            "nession_server_project_session_create",
            json!({
                "project_id": "invalid-project",
                "agent_id": "agent-1",
                "name": "alias-bad",
                "target": { "kind": "existing", "working_dir": "/srv/project" }
            }),
        ),
        Some("nession_server_project_session_create"),
    )
    .await;
    assert_eq!(alias_bad.status, 200);
    let alias_bad_json = alias_bad.json();
    assert_only_standard_jsonrpc_keys(&alias_bad_json, "modern deprecated call error");
    assert_eq!(alias_bad_json["result"]["isError"], json!(true));
    assert!(alias_bad_json["result"].get("structuredContent").is_none());
    let bad_err: Value = serde_json::from_str(
        alias_bad_json["result"]["content"][0]["text"]
            .as_str()
            .expect("error text"),
    )
    .expect("error JSON");
    assert_eq!(bad_err["error"]["kind"], json!("invalid_argument"));
    assert_eq!(
        bad_err["error"]["reason"],
        json!("PROJECT_CONTEXT_REQUIRED")
    );
    assert_eq!(
        alias_bad_json["result"]["_meta"]["nession/hints"][0]["code"],
        json!("tool_deprecated")
    );
    assert_eq!(
        harness.recorder.calls().len(),
        1,
        "refused alias call must not reach the backend"
    );

    // Legacy 2025-03-26: initialize + tools/list + deprecated call + retired tombstone
    let init = request(
        harness.addr,
        "POST",
        &[
            ("Authorization", format!("Bearer {TOKEN}")),
            ("Accept", "application/json, text/event-stream".to_string()),
        ],
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": LEGACY,
                "capabilities": {},
                "clientInfo": { "name": "compat-test", "version": "1.0" }
            }
        })
        .to_string(),
    )
    .await;
    assert_eq!(init.status, 200);
    let session = init
        .header("mcp-session-id")
        .expect("session id")
        .to_string();
    let legacy_headers = [
        ("Authorization", format!("Bearer {TOKEN}")),
        ("Accept", "application/json, text/event-stream".to_string()),
        ("Mcp-Session-Id", session),
        ("MCP-Protocol-Version", LEGACY.to_string()),
    ];
    let legacy_list = request(
        harness.addr,
        "POST",
        &legacy_headers,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }).to_string(),
    )
    .await
    .json();
    assert_only_standard_jsonrpc_keys(&legacy_list, "legacy tools/list");
    assert_eq!(
        legacy_list["result"]["_meta"]["nession/catalogFingerprint"],
        json!(modern_fp)
    );

    for retired in [
        "nession_agent_create_session",
        "nession_claude_get_transcript",
    ] {
        let retired_json = request(
            harness.addr,
            "POST",
            &legacy_headers,
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": retired,
                    "arguments": { "agent_id": "agent-1", "name": "old" }
                }
            })
            .to_string(),
        )
        .await
        .json();
        assert_only_standard_jsonrpc_keys(&retired_json, "legacy retired call");
        assert_eq!(retired_json["result"]["isError"], json!(true));
        assert!(retired_json["result"].get("structuredContent").is_none());
        let err: Value = serde_json::from_str(
            retired_json["result"]["content"][0]["text"]
                .as_str()
                .expect("error text"),
        )
        .expect("error JSON");
        assert_eq!(err["error"]["kind"], json!("unsupported"));
        assert_eq!(err["error"]["reason"], json!("tool_retired"));
        let hints = retired_json["result"]["_meta"]["nession/hints"]
            .as_array()
            .expect("retirement hints");
        assert_eq!(hints[0]["kind"], json!("retirement"));
        assert_eq!(hints[0]["code"], json!("tool_retired"));
        assert!(hints[0]["replacement"].as_str().is_some());
        assert!(hints[0]["since"].as_str().is_some());
        assert!(hints[0]["removal_version"].as_str().is_some());
    }

    // Second freshly started service instance must emit the exact same
    // content-addressed fingerprint (restart stability).
    let restarted = start(Arc::default()).await;
    let restarted_list = modern(
        restarted.addr,
        "tools/list",
        json!({ "_meta": modern_meta(MODERN) }),
        None,
    )
    .await
    .json();
    assert_eq!(
        restarted_list["result"]["_meta"]["nession/catalogFingerprint"],
        json!(modern_fp)
    );
}

/// `#5677` SC-05: a `2025-03-26` session that only completed `initialize`
/// (before any `tools/list`) still receives `notifications/tools/list_changed`
/// on an explicit catalog swap.
#[tokio::test]
async fn legacy_session_receives_list_changed_immediately_after_initialize() {
    let catalog = Arc::new(nession_mcp::McpCatalog::baseline().expect("baseline catalog"));
    let service = Arc::new(
        McpService::with_catalog(
            ServiceConfig::new(TOKEN),
            Arc::new(nession_mcp::UnavailableClusterBackend::new("no server")),
            Arc::new(nession_mcp::UnavailableNodeBackend::new("no agent")),
            Arc::clone(&catalog),
        )
        .expect("service"),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let serve_service = Arc::clone(&service);
    let server_task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let service = Arc::clone(&serve_service);
            tokio::spawn(async move {
                if let Ok(Sniffed::Http { stream, .. }) =
                    http::sniff(stream, http::DEFAULT_IO_TIMEOUT).await
                {
                    let _ = service.serve(stream).await;
                }
            });
        }
    });

    #[derive(Clone)]
    struct Watcher(tokio::sync::mpsc::UnboundedSender<()>);
    impl rmcp::ClientHandler for Watcher {
        async fn on_tool_list_changed(
            &self,
            _context: rmcp::service::NotificationContext<rmcp::RoleClient>,
        ) {
            let _ = self.0.send(());
        }
    }

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let client = Watcher(tx)
        .serve_with_lifecycle(
            StreamableHttpClientTransport::from_config(client_config(addr)),
            ClientLifecycleMode::Initialize,
        )
        .await
        .expect("legacy client");
    assert_eq!(
        client.peer_info().and_then(|info| info
            .capabilities
            .tools
            .as_ref()
            .and_then(|tools| tools.list_changed)),
        Some(true)
    );

    let initial_fp = catalog.snapshot().fingerprint().to_string();
    let manifest = nession_protocol::contracts::mcp::v1::McpToolManifest::new(vec![
        nession_protocol::contracts::mcp::v1::McpToolDescriptor {
            name: "fixture_dynamic_tool".to_string(),
            provider: "fixture".to_string(),
            description: "Dynamic tool for refresh test".to_string(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["agent_id"],
                "properties": { "agent_id": { "type": "string" } }
            }),
            output_schema: json!({
                "type": "object",
                "properties": { "ok": { "type": "boolean" } }
            }),
            routing: nession_protocol::contracts::mcp::v1::McpToolRouting::Agent,
            deprecation: None,
        },
    ]);
    let snapshot = catalog
        .reconfigure_from_manifest(&manifest, &[])
        .expect("reconfigure");
    assert_ne!(snapshot.fingerprint(), initial_fp);
    service.notify_catalog_changed();

    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("expected notifications/tools/list_changed without prior tools/list")
        .expect("channel open");

    let listed = client.list_tools(None).await.expect("tools/list");
    assert_eq!(listed.tools.len(), 61);
    assert_eq!(
        listed
            .meta
            .as_ref()
            .and_then(|m| m.0.get("nession/catalogFingerprint"))
            .and_then(Value::as_str),
        Some(snapshot.fingerprint())
    );

    client.cancel().await.expect("cancel");
    server_task.abort();
}

/// `#5819` SC-01/02/05/07: full 100-tool vs 95-tool (without `claude-code`) live
/// `McpService` composition parity, connector validation, deterministic
/// `catalogRevision` / distinct `catalogFingerprint`, `notifications/tools/list_changed`
/// on reconfigure, and standardized `{ "error": { "kind", "reason", "message" } }`
/// error envelope with hints strictly in `_meta["nession/hints"]`.
#[tokio::test]
async fn live_64_vs_59_composition_reconfigure_and_error_envelope_parity() {
    let owner_catalog =
        nession_mcp::canonical::CanonicalOwnerCatalog::builtin().expect("canonical owner catalog");
    let all_ext: Vec<_> = owner_catalog
        .tools()
        .map(|entry| entry.descriptor.clone())
        .collect();
    assert_eq!(all_ext.len(), 40);
    let without_claude: Vec<_> = all_ext
        .iter()
        .filter(|d| d.provider != "claude-code")
        .cloned()
        .collect();
    assert_eq!(without_claude.len(), 35);

    let full_manifest = nession_protocol::contracts::mcp::v1::McpToolManifest::new(all_ext);
    let partial_manifest =
        nession_protocol::contracts::mcp::v1::McpToolManifest::new(without_claude);

    let catalog = Arc::new(nession_mcp::McpCatalog::baseline().expect("baseline catalog"));
    let initial_snap = catalog
        .reconfigure_from_manifest(&full_manifest, &[])
        .expect("configure 100 tools");
    assert_eq!(initial_snap.tools().len(), 100);
    let full_rev = initial_snap.revision();
    let full_fp = initial_snap.fingerprint().to_string();

    let service = Arc::new(
        McpService::with_catalog(
            ServiceConfig::new(TOKEN),
            Arc::new(nession_mcp::UnavailableClusterBackend::new("no server")),
            Arc::new(nession_mcp::UnavailableNodeBackend::new("no agent")),
            Arc::clone(&catalog),
        )
        .expect("service"),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let serve_service = Arc::clone(&service);
    let server_task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let service = Arc::clone(&serve_service);
            tokio::spawn(async move {
                if let Ok(Sniffed::Http { stream, .. }) =
                    http::sniff(stream, http::DEFAULT_IO_TIMEOUT).await
                {
                    let _ = service.serve(stream).await;
                }
            });
        }
    });

    #[derive(Clone)]
    struct Watcher(tokio::sync::mpsc::UnboundedSender<()>);
    impl rmcp::ClientHandler for Watcher {
        async fn on_tool_list_changed(
            &self,
            _context: rmcp::service::NotificationContext<rmcp::RoleClient>,
        ) {
            let _ = self.0.send(());
        }
    }

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let client = Watcher(tx)
        .serve_with_lifecycle(
            StreamableHttpClientTransport::from_config(client_config(addr)),
            ClientLifecycleMode::Initialize,
        )
        .await
        .expect("legacy client");

    // 1. Live 100-tool `tools/list` passes strict connector validation with deterministic metadata.
    let canonical_doc: Value =
        serde_json::from_str(include_str!("../../catalog/mcp-canonical-catalog.v1.json"))
            .expect("canonical catalog json");
    let listed_64 = client.list_tools(None).await.expect("tools/list 100");
    assert_eq!(listed_64.tools.len(), 100);
    let meta_64 = listed_64.meta.as_ref().expect("meta on 100 tools/list");
    assert_eq!(
        meta_64
            .0
            .get("nession/catalogRevision")
            .and_then(Value::as_u64),
        Some(full_rev)
    );
    assert_eq!(
        meta_64
            .0
            .get("nession/catalogFingerprint")
            .and_then(Value::as_str),
        Some(full_fp.as_str())
    );
    let canonical_by_name: std::collections::BTreeMap<&str, &Value> = canonical_doc["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|entry| (entry["name"].as_str().expect("name"), entry))
        .collect();
    for tool in &listed_64.tools {
        let name = tool.name.as_ref();
        let input_schema = Value::Object((*tool.input_schema).clone());
        let issues =
            nession_mcp::schema_normalize::validate_connector_input_schema(name, &input_schema);
        assert!(
            issues.is_empty(),
            "live tool `{name}` failed connector validation: {issues:?}"
        );
        let canonical = canonical_by_name
            .get(name)
            .unwrap_or_else(|| panic!("live tool `{name}` missing from canonical catalog"));
        assert_eq!(
            input_schema, canonical["inputSchema"],
            "live `inputSchema` drifted for `{name}`"
        );
    }

    // 2. Reconfigure 100 -> 95 advances revision, produces a distinct fingerprint,
    //    and pushes `notifications/tools/list_changed`.
    let snap_59 = catalog
        .reconfigure_from_manifest(&partial_manifest, &[])
        .expect("configure 95 tools");
    assert_eq!(snap_59.tools().len(), 95);
    assert!(snap_59.revision() > full_rev);
    assert_ne!(snap_59.fingerprint(), full_fp);
    service.notify_catalog_changed();

    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("expected notifications/tools/list_changed on 100 -> 95 reconfigure")
        .expect("channel open");

    let listed_59 = client.list_tools(None).await.expect("tools/list 95");
    assert_eq!(listed_59.tools.len(), 95);
    let meta_59 = listed_59.meta.as_ref().expect("meta on 95 tools/list");
    assert_eq!(
        meta_59
            .0
            .get("nession/catalogRevision")
            .and_then(Value::as_u64),
        Some(snap_59.revision())
    );
    assert_eq!(
        meta_59
            .0
            .get("nession/catalogFingerprint")
            .and_then(Value::as_str),
        Some(snap_59.fingerprint())
    );

    // 3. Error envelope parity on invalid call + retired tool call.
    let err_result = client
        .call_tool(CallToolRequestParams::new("nession_agent_create_session"))
        .await
        .expect("retired tool returns tool-level error result");
    assert_eq!(err_result.is_error, Some(true));
    assert!(
        err_result.structured_content.is_none(),
        "error responses must omit structuredContent"
    );
    let err_text = err_result
        .content
        .iter()
        .find_map(|block| match block {
            ContentBlock::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .expect("text error body");
    let err_json: Value = serde_json::from_str(err_text).expect("json error envelope");
    let err_obj = err_json["error"].as_object().expect("error object");
    let kind = err_obj["kind"].as_str().expect("error.kind");
    let reason = err_obj["reason"].as_str().expect("error.reason");
    let message = err_obj["message"].as_str().expect("error.message");
    assert_eq!(kind, "unsupported");
    assert_eq!(reason, "tool_retired");
    assert!(!message.trim().is_empty());
    assert!(err_result
        .meta
        .as_ref()
        .and_then(|m| m.0.get("nession/hints"))
        .is_some());

    client.cancel().await.expect("cancel");
    server_task.abort();
}
