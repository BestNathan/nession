//! `mcp_config` v1 — non-project, user-level MCP configuration contracts (`#3251`).
//!
//! Configuration facts ONLY: no stdio command execution, no HTTP/SSE probing,
//! no reachability check, no tool discovery, and no tool execution.
//!
//! Strictly independent from `skills` (`contracts/skills/v1.rs`).

use serde::{Deserialize, Serialize};

// ── Wire constants ──────────────────────────────────────────────────────

pub const WIRE_SERVER_MCP_CONFIG_ADAPTERS: &str = "server.mcp-config.adapters";
pub const WIRE_AGENT_MCP_CONFIG_ADAPTERS: &str = "agent.mcp-config.adapters";

pub const WIRE_SERVER_MCP_CONFIG_LIST: &str = "server.mcp-config.list";
pub const WIRE_AGENT_MCP_CONFIG_LIST: &str = "agent.mcp-config.list";

pub const WIRE_SERVER_MCP_CONFIG_GET: &str = "server.mcp-config.get";
pub const WIRE_AGENT_MCP_CONFIG_GET: &str = "agent.mcp-config.get";

pub const WIRE_SERVER_MCP_CONFIG_CREATE: &str = "server.mcp-config.create";
pub const WIRE_AGENT_MCP_CONFIG_CREATE: &str = "agent.mcp-config.create";

pub const WIRE_SERVER_MCP_CONFIG_UPDATE: &str = "server.mcp-config.update";
pub const WIRE_AGENT_MCP_CONFIG_UPDATE: &str = "agent.mcp-config.update";

pub const WIRE_SERVER_MCP_CONFIG_REMOVE: &str = "server.mcp-config.remove";
pub const WIRE_AGENT_MCP_CONFIG_REMOVE: &str = "agent.mcp-config.remove";

pub const WIRE_SERVER_MCP_CONFIG_SHARE_PREVIEW: &str = "server.mcp-config.share-preview";
pub const WIRE_AGENT_MCP_CONFIG_SHARE_PREVIEW: &str = "agent.mcp-config.share-preview";

pub const WIRE_SERVER_MCP_CONFIG_SHARE_APPLY: &str = "server.mcp-config.share-apply";
pub const WIRE_AGENT_MCP_CONFIG_SHARE_APPLY: &str = "agent.mcp-config.share-apply";

pub const WIRE_SERVER_MCP_CONFIG_SHARE_REMOVE: &str = "server.mcp-config.share-remove";
pub const WIRE_AGENT_MCP_CONFIG_SHARE_REMOVE: &str = "agent.mcp-config.share-remove";

pub const WIRE_SERVER_MCP_CONFIG_SHARE_RESYNC: &str = "server.mcp-config.share-resync";
pub const WIRE_AGENT_MCP_CONFIG_SHARE_RESYNC: &str = "agent.mcp-config.share-resync";

// ── Bounds ──────────────────────────────────────────────────────────────

pub const MCP_CONFIG_MAX_NAME_CHARS: usize = 80;
pub const MCP_CONFIG_MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

// ── Core Domain Types ───────────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpAdapterId {
    Global,
    Claude,
    Codex,
    Agy,
}

impl McpAdapterId {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
        }
    }
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpAdapterStatus {
    Available,
    ReadOnly,
    Unsupported,
    Unavailable,
    Error,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpConfigFormat {
    Json,
    Toml,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTransportKind {
    Stdio,
    Http,
    Sse,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpConfigOwnership {
    Managed,
    External,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpConfigErrorKind {
    InvalidRequest,
    InvalidName,
    InvalidEndpoint,
    SessionNotFound,
    IncarnationMismatch,
    ContextUnavailable,
    SandboxUnsupported,
    AgentOffline,
    Timeout,
    AdapterUnsupported,
    TransportUnsupported,
    ReadOnly,
    NotFound,
    AlreadyExists,
    Conflict,
    RevisionConflict,
    CopyModifiedConflict,
    ExternalConfirmationRequired,
    PreviewTokenInvalid,
    PreviewTokenExpired,
    MalformedConfig,
    PermissionDenied,
    IoError,
    Unsupported,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigError {
    pub kind: McpConfigErrorKind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<McpAdapterId>,
}

impl McpConfigError {
    pub fn new(kind: McpConfigErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            adapter: None,
        }
    }

    pub fn for_adapter(
        kind: McpConfigErrorKind,
        adapter: McpAdapterId,
        message: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            message: message.into(),
            adapter: Some(adapter),
        }
    }
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpAdapterInfo {
    pub id: McpAdapterId,
    pub display_name: String,
    pub status: McpAdapterStatus,
    pub config_path: String,
    pub format: McpConfigFormat,
    pub readable: bool,
    pub writable: bool,
    pub is_nession_local_global: bool,
    pub supported_transports: Vec<McpTransportKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpAdapterPartialError {
    pub adapter: McpAdapterId,
    pub kind: McpConfigErrorKind,
    pub message: String,
}

/// Redacted representation of an env var or HTTP header key.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpCredentialEntry {
    pub key: String,
    pub is_secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_var_ref: Option<String>,
    pub masked_preview: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpSecretAction {
    Keep,
    Set,
    Remove,
}

/// Secret-preserving mutation directive for an env var or header key.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpSecretMutation {
    pub key: String,
    pub action: McpSecretAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

/// Redacted MCP definition returned over the wire (never exposes literal secrets).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpDefinitionView {
    pub name: String,
    pub transport: McpTransportKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_token_env_var: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub env_entries: Vec<McpCredentialEntry>,
    #[serde(default)]
    pub header_entries: Vec<McpCredentialEntry>,
    #[serde(default)]
    pub preserved_extra_fields: Vec<String>,
}

/// Write payload for creating or updating one MCP definition.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpDefinitionInput {
    pub name: String,
    pub transport: McpTransportKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_token_env_var: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub env_mutations: Vec<McpSecretMutation>,
    #[serde(default)]
    pub header_mutations: Vec<McpSecretMutation>,
}

/// Explicit share binding between a source MCP entry and a converted target copy.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpBindingSummary {
    pub binding_id: String,
    pub source_adapter: McpAdapterId,
    pub source_name: String,
    pub target_adapter: McpAdapterId,
    pub target_name: String,
    pub last_source_revision: String,
    pub last_target_revision: String,
    pub updated_at: String,
    #[serde(default)]
    pub source_drifted: bool,
    #[serde(default)]
    pub target_drifted: bool,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpInstanceSummary {
    /// Opaque ID scoped to `(agent_id, context_key, adapter, server_name)`.
    pub instance_id: String,
    pub adapter: McpAdapterId,
    pub name: String,
    pub transport: McpTransportKind,
    pub config_path: String,
    pub format: McpConfigFormat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_preview: Option<String>,
    pub ownership: McpConfigOwnership,
    pub readable: bool,
    pub writable: bool,
    pub revision: String,
    pub has_secrets: bool,
    #[serde(default)]
    pub name_conflict: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_instance_id: Option<String>,
    #[serde(default)]
    pub copy_out_of_sync: bool,
    #[serde(default)]
    pub copy_modified_locally: bool,
    #[serde(default)]
    pub dependent_count: u32,
}

/// Group of MCP entries linked strictly by explicit share binding.
/// Identical names alone never merge entries.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpGroup {
    pub group_id: String,
    pub name: String,
    pub group_reason: String,
    #[serde(default)]
    pub name_conflict: bool,
    pub instances: Vec<McpInstanceSummary>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigDetail {
    pub instance: McpInstanceSummary,
    pub definition: McpDefinitionView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<McpBindingSummary>,
    pub dependent_bindings: Vec<McpBindingSummary>,
}

/// Preview produced before converting/copying an MCP definition into a target adapter.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpSharePreview {
    pub preview_token: String,
    pub expires_at: String,
    pub source_instance_id: String,
    pub source_adapter: McpAdapterId,
    pub source_revision: String,
    pub target_adapter: McpAdapterId,
    pub target_name: String,
    pub target_path: String,
    pub target_format: McpConfigFormat,
    pub rendered_preview: String,
    pub mapped_fields: Vec<String>,
    pub unmapped_fields: Vec<String>,
    pub excluded_credentials: Vec<String>,
    pub missing_required_inputs: Vec<String>,
    pub conflict: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsupported_reason: Option<String>,
}

/// Explicit credential input supplied by the user when confirming a share apply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpExplicitCredential {
    pub scope: String,
    pub key: String,
    pub value: String,
}

// ── Wire Request / Response Payloads ────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigContextRequest {
    pub session_id: String,
    pub expected_instance_id: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigAdaptersResponse {
    pub session_id: String,
    pub instance_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_user: Option<String>,
    #[serde(default)]
    pub adapters: Vec<McpAdapterInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<McpConfigError>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigListResponse {
    pub session_id: String,
    pub instance_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_user: Option<String>,
    #[serde(default)]
    pub adapters: Vec<McpAdapterInfo>,
    #[serde(default)]
    pub groups: Vec<McpGroup>,
    #[serde(default)]
    pub partial_errors: Vec<McpAdapterPartialError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<McpConfigError>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigGetRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub config_instance_id: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigGetResponse {
    pub session_id: String,
    pub instance_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<McpConfigDetail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<McpConfigError>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigCreateRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub adapter: McpAdapterId,
    pub definition: McpDefinitionInput,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigUpdateRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub config_instance_id: String,
    pub expected_revision: String,
    pub definition: McpDefinitionInput,
    #[serde(default)]
    pub confirm_external: bool,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigMutationResponse {
    pub session_id: String,
    pub instance_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<McpConfigDetail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<McpConfigError>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigRemoveRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub config_instance_id: String,
    pub expected_revision: String,
    #[serde(default)]
    pub confirm_external: bool,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigRemoveResponse {
    pub session_id: String,
    pub instance_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<McpConfigError>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigSharePreviewRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub source_instance_id: String,
    pub target_adapter: McpAdapterId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_name: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigSharePreviewResponse {
    pub session_id: String,
    pub instance_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<McpSharePreview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<McpConfigError>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigShareApplyRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub preview_token: String,
    pub idempotency_key: String,
    #[serde(default)]
    pub explicit_credentials: Vec<McpExplicitCredential>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigShareRemoveRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub config_instance_id: String,
    pub expected_revision: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfigShareResyncRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub config_instance_id: String,
    pub expected_revision: String,
}
