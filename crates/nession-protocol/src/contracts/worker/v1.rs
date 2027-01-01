//! `worker` v1 contracts — reusable, Server-owned execution configuration
//! templates with optional Work prompt augmentation (#5770).
//!
//! Ownership boundaries (`One owner per responsibility`):
//! - **Worker** (`worker-<uuid>`) owns reusable execution configuration with
//!   durable revision compare-and-swap (CAS). It is **not** a persistent daemon
//!   process, an Agent (host node), or a Session (live work incarnation).
//! - **ENV** (#170) owns model selection, account selection, and API
//!   credentials. `WorkerDefinition`, create, and update schemas intentionally
//!   exclude `model` and `account_ref` and reject them fail-closed.
//! - **Project** (#3021) is optional: [`WorkerTarget::Project`] references a
//!   Project (and optional Existing Location narrowing), whereas
//!   [`WorkerTarget::Direct`] targets an Agent + absolute directory directly.
//!   [`WorkerEnvSelection::InheritProject`] is forbidden on Direct targets.
//! - **Work** (#2541) uses pure references ([`WorkerWorkRef`]) — external
//!   GitHub Issue bodies, titles, states, and URLs are never persisted locally.
//! - **Timer** (#3807 / #5771) owns scheduling and triggers; follow-up #5771
//!   reuses Worker via `worker_execution`.
//!
//! Every Nession wire field is `snake_case`. Every `Option` field carries
//! `#[serde(default, skip_serializing_if = "Option::is_none")]`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::contracts::coding_agent::CodingAgentProviderId;
use crate::contracts::project::v1::is_valid_project_id;

// ── Bounds & Constants ──────────────────────────────────────────────────

pub const WORKER_ID_PREFIX: &str = "worker-";
pub const WORKER_ID_MAX_CHARS: usize = 64;
pub const WORKER_NAME_MAX_CHARS: usize = 120;
pub const WORKER_DESCRIPTION_MAX_CHARS: usize = 2000;
pub const WORKER_BASE_PROMPT_MAX_CHARS: usize = 16384;
pub const WORKER_EXTRA_PROMPT_MAX_CHARS: usize = 8192;
pub const WORKER_ENV_FILES_LIMIT: usize = 32;
pub const WORKER_ENV_FILE_NAME_MAX_CHARS: usize = 128;
pub const WORKER_SANDBOX_PROFILE_MAX_CHARS: usize = 256;
pub const WORKER_PATH_MAX_CHARS: usize = 4096;
pub const WORKER_AGENT_ID_MAX_CHARS: usize = 128;
pub const WORKER_PROJECT_ID_MAX_CHARS: usize = 128;
pub const WORKER_WORK_REF_KEY_MAX_CHARS: usize = 256;
pub const WORKER_SOURCE_SESSION_ID_MAX_CHARS: usize = 256;
pub const WORKER_MIN_TIMEOUT_SECONDS: u64 = 30;
pub const WORKER_MAX_TIMEOUT_SECONDS: u64 = 86400;
pub const WORKER_DEFAULT_TIMEOUT_SECONDS: u64 = 900;
pub const WORKERS_CHANGED_EVENT_VERSION: u32 = 1;

/// Canonical wire strings for Server Worker Protocol Units.
pub const WIRE_SERVER_WORKER_CREATE: &str = "server.worker.create";
pub const WIRE_SERVER_WORKER_GET: &str = "server.worker.get";
pub const WIRE_SERVER_WORKER_LIST: &str = "server.worker.list";
pub const WIRE_SERVER_WORKER_UPDATE: &str = "server.worker.update";
pub const WIRE_SERVER_WORKER_DELETE: &str = "server.worker.delete";
pub const WIRE_SERVER_WORKER_RUN: &str = "server.worker.run";

/// Field names rejected fail-closed because #170 ENV owns model, account,
/// and credentials.
pub const FORBIDDEN_WORKER_FIELDS: &[&str] = &["model", "account_ref"];

// ── Errors ──────────────────────────────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerErrorKind {
    Invalid,
    NotFound,
    Duplicate,
    RevisionConflict,
    Unauthorized,
    Unavailable,
    ForbiddenField,
    WorkUnresolvable,
    SandboxRefused,
}

impl WorkerErrorKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::NotFound => "not_found",
            Self::Duplicate => "duplicate",
            Self::RevisionConflict => "revision_conflict",
            Self::Unauthorized => "unauthorized",
            Self::Unavailable => "unavailable",
            Self::ForbiddenField => "forbidden_field",
            Self::WorkUnresolvable => "work_unresolvable",
            Self::SandboxRefused => "sandbox_refused",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerValidationError {
    pub kind: WorkerErrorKind,
    pub message: String,
}

impl WorkerValidationError {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            kind: WorkerErrorKind::Invalid,
            message: message.into(),
        }
    }

    pub fn forbidden_field(message: impl Into<String>) -> Self {
        Self {
            kind: WorkerErrorKind::ForbiddenField,
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for WorkerValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for WorkerValidationError {}

// ── Domain Enums ────────────────────────────────────────────────────────

/// Coding agent provider launched by a Worker.
///
/// Backed by the single canonical [`CodingAgentProviderId`] owner (#5886).
/// Serializes with the Worker v1 wire/SQLite spelling (preserving existing
/// `"claude-code"` rows and external v1 API contracts) while deserializing
/// both canonical (`"claude"`) and legacy (`"claude-code"`) inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct WorkerProviderId(CodingAgentProviderId);

#[allow(non_upper_case_globals)]
impl WorkerProviderId {
    pub const ClaudeCode: Self = Self(CodingAgentProviderId::Claude);
    pub const Codex: Self = Self(CodingAgentProviderId::Codex);
    pub const Agy: Self = Self(CodingAgentProviderId::Agy);

    /// Return the underlying canonical [`CodingAgentProviderId`].
    #[must_use]
    pub const fn canonical(self) -> CodingAgentProviderId {
        self.0
    }

    /// Canonical Coding Agent runtime/wire provider ID (`"claude"`, `"codex"`, `"agy"`).
    ///
    /// Use this when calling Agent Coding Agent endpoints, `CommandEnvelope`,
    /// or Timer runtime adapters. Matches concurrent `#5882`'s helper signature.
    #[must_use]
    pub const fn coding_agent_provider_id(self) -> &'static str {
        self.0.as_str()
    }

    /// Legacy v1 Worker wire and SQLite string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.0.legacy_worker_v1_wire_id()
    }

    /// Parse either legacy v1 (`"claude-code"`) or canonical (`"claude"`) input.
    #[must_use]
    pub fn parse_str(value: &str) -> Option<Self> {
        CodingAgentProviderId::parse_legacy_compat(value).map(Self)
    }
}

impl From<CodingAgentProviderId> for WorkerProviderId {
    fn from(value: CodingAgentProviderId) -> Self {
        Self(value)
    }
}

impl From<WorkerProviderId> for CodingAgentProviderId {
    fn from(value: WorkerProviderId) -> Self {
        value.0
    }
}

impl Serialize for WorkerProviderId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for WorkerProviderId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse_str(&raw).ok_or_else(|| {
            serde::de::Error::unknown_variant(
                &raw,
                CodingAgentProviderId::legacy_compat_input_values(),
            )
        })
    }
}

#[cfg(feature = "schema")]
impl schemars::JsonSchema for WorkerProviderId {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("WorkerProviderId")
    }

    fn json_schema(_gen: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let enum_values: Vec<serde_json::Value> =
            CodingAgentProviderId::legacy_worker_v1_wire_values()
                .iter()
                .map(|v| serde_json::Value::String((*v).to_string()))
                .collect();
        schemars::json_schema!({
            "type": "string",
            "enum": enum_values
        })
    }
}

#[cfg(feature = "codegen")]
impl ts_rs::TS for WorkerProviderId {
    type WithoutGenerics = Self;
    type OptionInnerType = Self;

    fn ident(_cfg: &ts_rs::Config) -> String {
        "WorkerProviderId".to_string()
    }

    fn name(_cfg: &ts_rs::Config) -> String {
        "WorkerProviderId".to_string()
    }

    fn inline(_cfg: &ts_rs::Config) -> String {
        CodingAgentProviderId::legacy_worker_v1_wire_values()
            .iter()
            .map(|v| format!("\"{v}\""))
            .collect::<Vec<_>>()
            .join(" | ")
    }

    fn decl(cfg: &ts_rs::Config) -> String {
        format!("type {} = {};", Self::name(cfg), Self::inline(cfg))
    }

    fn decl_concrete(cfg: &ts_rs::Config) -> String {
        Self::decl(cfg)
    }
}

/// How the Worker enters its configured coding agent provider.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerLaunchMode {
    #[default]
    ManagedAcp,
    InteractiveTui,
}

impl WorkerLaunchMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ManagedAcp => "managed_acp",
            Self::InteractiveTui => "interactive_tui",
        }
    }

    pub fn parse_str(value: &str) -> Option<Self> {
        match value {
            "managed_acp" => Some(Self::ManagedAcp),
            "interactive_tui" => Some(Self::InteractiveTui),
            _ => None,
        }
    }
}

/// Permission scope declared for sessions launched by this Worker.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerPermissionScope {
    #[default]
    ReadOnly,
    WorkspaceWrite,
}

impl WorkerPermissionScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::WorkspaceWrite => "workspace_write",
        }
    }

    pub fn parse_str(value: &str) -> Option<Self> {
        match value {
            "read_only" => Some(Self::ReadOnly),
            "workspace_write" => Some(Self::WorkspaceWrite),
            _ => None,
        }
    }
}

/// Session retention policy applied to Worker-launched runs.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerCleanupPolicy {
    #[default]
    ReclaimOnSuccess,
    RetainAlways,
}

impl WorkerCleanupPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReclaimOnSuccess => "reclaim_on_success",
            Self::RetainAlways => "retain_always",
        }
    }

    pub fn parse_str(value: &str) -> Option<Self> {
        match value {
            "reclaim_on_success" => Some(Self::ReclaimOnSuccess),
            "retain_always" => Some(Self::RetainAlways),
            _ => None,
        }
    }
}

// ── Target & ENV Selection ──────────────────────────────────────────────

/// Mutually exclusive execution target: Project-backed or Direct Agent+dir.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkerTarget {
    /// Launch inside a declared Project Existing Location.
    /// When `agent_id` / `path` are omitted, the Project must resolve
    /// unambiguously to exactly one Existing Location.
    Project {
        project_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        location_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkout_mode: Option<crate::contracts::project::v1::LocationCheckoutMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// Launch directly on an Agent at an absolute working directory without
    /// requiring a Project declaration.
    Direct {
        agent_id: String,
        working_dir: String,
    },
}

impl WorkerTarget {
    pub const fn kind_str(&self) -> &'static str {
        match self {
            Self::Project { .. } => "project",
            Self::Direct { .. } => "direct",
        }
    }

    pub fn project_id(&self) -> Option<&str> {
        match self {
            Self::Project { project_id, .. } => Some(project_id.as_str()),
            Self::Direct { .. } => None,
        }
    }

    pub fn agent_id(&self) -> Option<&str> {
        match self {
            Self::Project { agent_id, .. } => agent_id.as_deref(),
            Self::Direct { agent_id, .. } => Some(agent_id.as_str()),
        }
    }
}

/// ENV selection aligned with #3649 `EnvSelectionMode`.
///
/// `InheritProject` is valid **only** when `target` is [`WorkerTarget::Project`].
/// Model selection, account selection, and credentials live exclusively in
/// #170 ENV profiles referenced here (or inherited from the Project).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkerEnvSelection {
    InheritProject,
    Replace {
        #[serde(default)]
        env_files: Vec<String>,
    },
}

// ── Work Pure References (#2541) ────────────────────────────────────────

/// Discriminator for a pure-reference [`WorkerWorkRef`].
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerWorkRefKind {
    Native,
    GithubIssue,
}

impl WorkerWorkRefKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::GithubIssue => "github_issue",
        }
    }

    pub fn parse_str(value: &str) -> Option<Self> {
        match value {
            "native" => Some(Self::Native),
            "github_issue" => Some(Self::GithubIssue),
            _ => None,
        }
    }
}

/// Pure reference to a Work item (#2541). External GitHub Issue bodies,
/// titles, states, labels, and URLs are never persisted in Server DB.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerWorkRef {
    pub kind: WorkerWorkRefKind,
    pub ref_key: String,
}

impl WorkerWorkRef {
    pub fn canonical_string(&self) -> String {
        format!("{}:{}", self.kind.as_str(), self.ref_key)
    }
}

/// Parse a canonical GitHub Issue reference key: either Worker V1 shorthand
/// (`<owner>/<repo>#<positive_u64>`) or `#2541`'s canonical form
/// (`<host>/<owner>/<repo>#<positive_u64>`).
pub fn parse_github_issue_ref(ref_key: &str) -> Option<(String, String, u64)> {
    let trimmed = ref_key.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    if let Ok(canonical) = crate::contracts::work::v1::canonicalize_github_issue_key(trimmed) {
        let (repo_path, num_str) = canonical.split_once('#')?;
        let mut parts = repo_path.split('/');
        let _host = parts.next()?;
        let owner = parts.next()?;
        let repo = parts.next()?;
        let number: u64 = num_str.parse().ok()?;
        return Some((owner.to_string(), repo.to_string(), number));
    }
    let (repo_path, num_str) = trimmed.split_once('#')?;
    if num_str.is_empty() || !num_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number: u64 = num_str.parse().ok()?;
    if number == 0 {
        return None;
    }
    let (owner, repo) = repo_path.split_once('/')?;
    if owner.is_empty() || repo.is_empty() || repo.contains('/') {
        return None;
    }
    let valid_seg = |seg: &str| {
        !seg.starts_with('.')
            && seg != ".."
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if !valid_seg(owner) || !valid_seg(repo) {
        return None;
    }
    Some((owner.to_string(), repo.to_string(), number))
}

// ── Core Types ──────────────────────────────────────────────────────────

/// Server-owned reusable execution configuration template.
///
/// Intentionally excludes `model` and `account_ref`: both are owned solely
/// by #170 ENV bindings (`env_selection`).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerDefinition {
    pub worker_id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub revision: u64,
    pub target: WorkerTarget,
    pub env_selection: WorkerEnvSelection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_profile: Option<String>,
    pub permission_scope: WorkerPermissionScope,
    pub provider_id: WorkerProviderId,
    pub launch_mode: WorkerLaunchMode,
    pub base_prompt: String,
    pub cleanup_policy: WorkerCleanupPolicy,
    pub default_timeout_seconds: u64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Durable Session provenance recorded when a Session is launched by a Worker.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionWorkerProvenance {
    pub origin: String,
    pub worker_id: String,
    pub worker_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_ref: Option<WorkerWorkRef>,
}

/// Pure-reference receipt of the M:N `Work <-> Session` binding (#2541)
/// created when a Worker run includes a `work_ref`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerWorkSessionBindingReceipt {
    pub binding_id: String,
    pub work_ref: WorkerWorkRef,
    pub agent_id: String,
    pub session_id: String,
    pub instance_id: String,
    pub relation_state: String,
    pub bound_at: u64,
}

// ── Protocol Unit Payloads ──────────────────────────────────────────────

fn default_timeout_seconds() -> u64 {
    WORKER_DEFAULT_TIMEOUT_SECONDS
}

/// `server.worker.create` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerCreatePayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub target: WorkerTarget,
    pub env_selection: WorkerEnvSelection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_profile: Option<String>,
    #[serde(default)]
    pub permission_scope: WorkerPermissionScope,
    pub provider_id: WorkerProviderId,
    #[serde(default)]
    pub launch_mode: WorkerLaunchMode,
    pub base_prompt: String,
    #[serde(default)]
    pub cleanup_policy: WorkerCleanupPolicy,
    #[serde(default = "default_timeout_seconds")]
    pub default_timeout_seconds: u64,
}

/// `server.worker.get` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerGetPayload {
    pub worker_id: String,
}

/// `server.worker.get` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerGetResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<WorkerDefinition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<WorkerErrorKind>,
}

/// `server.worker.list` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerListPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

/// `server.worker.list` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerListResponsePayload {
    pub workers: Vec<WorkerDefinition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `server.worker.update` request (requires CAS `expected_revision`).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerUpdatePayload {
    pub worker_id: String,
    pub expected_revision: u64,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub target: WorkerTarget,
    pub env_selection: WorkerEnvSelection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_profile: Option<String>,
    pub permission_scope: WorkerPermissionScope,
    pub provider_id: WorkerProviderId,
    pub launch_mode: WorkerLaunchMode,
    pub base_prompt: String,
    pub cleanup_policy: WorkerCleanupPolicy,
    pub default_timeout_seconds: u64,
}

/// Shared reply for `server.worker.create` and `server.worker.update`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerMutationResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<WorkerDefinition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<WorkerErrorKind>,
}

/// `server.worker.delete` request (requires CAS `expected_revision`).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerDeletePayload {
    pub worker_id: String,
    pub expected_revision: u64,
}

/// `server.worker.delete` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerDeleteResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<WorkerErrorKind>,
}

/// `server.worker.run` request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerRunPayload {
    pub worker_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_ref: Option<WorkerWorkRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleanup_policy_override: Option<WorkerCleanupPolicy>,
    /// Optional Session ID (`<agent_id>:<session_name>`) whose live Git
    /// context is used to resolve a `github_issue` Work reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_session_id: Option<String>,
}

/// `server.worker.run` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerRunResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<SessionWorkerProvenance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_binding: Option<WorkerWorkSessionBindingReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composed_prompt: Option<String>,
    #[serde(default)]
    pub provider_entered: bool,
    #[serde(default)]
    pub prompt_submitted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission_receipt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<WorkerErrorKind>,
}

// ── Validators ──────────────────────────────────────────────────────────

/// Scan a raw JSON payload for forbidden duplicate fields owned by #170 ENV
/// (`model`, `account_ref`). Returns `WorkerErrorKind::ForbiddenField` with a
/// clear message before generic deserialization can obscure the cause.
pub fn reject_forbidden_worker_fields(value: &Value) -> Result<(), WorkerValidationError> {
    scan_forbidden_fields(value, "$")
}

fn scan_forbidden_fields(value: &Value, path: &str) -> Result<(), WorkerValidationError> {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if FORBIDDEN_WORKER_FIELDS.contains(&k.as_str()) {
                    return Err(WorkerValidationError::forbidden_field(format!(
                        "field `{k}` at {path}.{k} is rejected: model, account, and credentials are owned solely by #170 ENV bindings (env_selection)"
                    )));
                }
                scan_forbidden_fields(v, &format!("{path}.{k}"))?;
            }
        }
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                scan_forbidden_fields(item, &format!("{path}[{idx}]"))?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub fn validate_worker_id(worker_id: &str) -> Result<(), WorkerValidationError> {
    let trimmed = worker_id.trim();
    if trimmed.is_empty() || trimmed != worker_id {
        return Err(WorkerValidationError::invalid(
            "worker_id must be non-empty without surrounding whitespace",
        ));
    }
    if !trimmed.starts_with(WORKER_ID_PREFIX) {
        return Err(WorkerValidationError::invalid(format!(
            "worker_id must start with `{WORKER_ID_PREFIX}`"
        )));
    }
    if trimmed.chars().count() > WORKER_ID_MAX_CHARS {
        return Err(WorkerValidationError::invalid(format!(
            "worker_id must be at most {WORKER_ID_MAX_CHARS} characters"
        )));
    }
    let suffix = &trimmed[WORKER_ID_PREFIX.len()..];
    if suffix.is_empty()
        || !suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(WorkerValidationError::invalid(
            "worker_id suffix must contain only ASCII letters, digits, '-' or '_'",
        ));
    }
    Ok(())
}

pub fn validate_worker_target(target: &WorkerTarget) -> Result<(), WorkerValidationError> {
    match target {
        WorkerTarget::Project {
            project_id,
            location_id,
            checkout_mode: _,
            agent_id,
            path,
        } => {
            if project_id.chars().count() > WORKER_PROJECT_ID_MAX_CHARS
                || !is_valid_project_id(project_id)
            {
                return Err(WorkerValidationError::invalid(
                    "target.project_id must be a valid Project identifier",
                ));
            }
            if let Some(loc_id) = location_id.as_deref() {
                if !crate::contracts::project::v1::is_valid_location_id(loc_id) {
                    return Err(WorkerValidationError::invalid(
                        "target.location_id must be a valid loc-<uuid> identifier",
                    ));
                }
            }
            if let Some(aid) = agent_id.as_deref() {
                validate_non_empty_single_line(aid, WORKER_AGENT_ID_MAX_CHARS, "target.agent_id")?;
            }
            if let Some(p) = path.as_deref() {
                validate_absolute_path(p, "target.path")?;
            }
        }
        WorkerTarget::Direct {
            agent_id,
            working_dir,
        } => {
            validate_non_empty_single_line(agent_id, WORKER_AGENT_ID_MAX_CHARS, "target.agent_id")?;
            validate_absolute_path(working_dir, "target.working_dir")?;
        }
    }
    Ok(())
}

pub fn validate_worker_env_selection(
    target: &WorkerTarget,
    env_selection: &WorkerEnvSelection,
) -> Result<(), WorkerValidationError> {
    match env_selection {
        WorkerEnvSelection::InheritProject => {
            if matches!(target, WorkerTarget::Direct { .. }) {
                return Err(WorkerValidationError::invalid(
                    "env_selection `inherit_project` is forbidden on Direct targets; use `replace` with explicit env_files",
                ));
            }
        }
        WorkerEnvSelection::Replace { env_files } => {
            if env_files.len() > WORKER_ENV_FILES_LIMIT {
                return Err(WorkerValidationError::invalid(format!(
                    "env_selection.env_files must contain at most {WORKER_ENV_FILES_LIMIT} entries"
                )));
            }
            let mut seen = std::collections::BTreeSet::new();
            for (idx, file) in env_files.iter().enumerate() {
                let field = format!("env_selection.env_files[{idx}]");
                validate_non_empty_single_line(file, WORKER_ENV_FILE_NAME_MAX_CHARS, &field)?;
                if file.contains('/') || file.contains('\\') || file.contains("..") {
                    return Err(WorkerValidationError::invalid(format!(
                        "{field} must be a bare env file name without path separators or `..`"
                    )));
                }
                if !seen.insert(file.as_str()) {
                    return Err(WorkerValidationError::invalid(format!(
                        "{field} duplicates env file `{file}`"
                    )));
                }
            }
        }
    }
    Ok(())
}

pub fn validate_worker_work_ref(work_ref: &WorkerWorkRef) -> Result<(), WorkerValidationError> {
    let key = work_ref.ref_key.trim();
    if key.is_empty() || key != work_ref.ref_key {
        return Err(WorkerValidationError::invalid(
            "work_ref.ref_key must be non-empty without surrounding whitespace",
        ));
    }
    if key.chars().count() > WORKER_WORK_REF_KEY_MAX_CHARS {
        return Err(WorkerValidationError::invalid(format!(
            "work_ref.ref_key must be at most {WORKER_WORK_REF_KEY_MAX_CHARS} characters"
        )));
    }
    if key.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(WorkerValidationError::invalid(
            "work_ref.ref_key must not contain whitespace or control characters",
        ));
    }
    match work_ref.kind {
        WorkerWorkRefKind::Native => {
            if !key.starts_with("work-") || key.len() <= "work-".len() {
                return Err(WorkerValidationError::invalid(
                    "native work_ref.ref_key must start with `work-`",
                ));
            }
        }
        WorkerWorkRefKind::GithubIssue => {
            if parse_github_issue_ref(key).is_none() {
                return Err(WorkerValidationError::invalid(
                    "github_issue work_ref.ref_key must match `<owner>/<repo>#<number>`",
                ));
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn validate_common_fields(
    name: &str,
    description: &str,
    target: &WorkerTarget,
    env_selection: &WorkerEnvSelection,
    sandbox_profile: Option<&str>,
    base_prompt: &str,
    default_timeout_seconds: u64,
) -> Result<(), WorkerValidationError> {
    validate_non_empty_single_line(name, WORKER_NAME_MAX_CHARS, "name")?;
    validate_bounded_multiline(
        description,
        WORKER_DESCRIPTION_MAX_CHARS,
        "description",
        true,
    )?;
    validate_worker_target(target)?;
    validate_worker_env_selection(target, env_selection)?;
    if let Some(profile) = sandbox_profile {
        validate_non_empty_single_line(
            profile,
            WORKER_SANDBOX_PROFILE_MAX_CHARS,
            "sandbox_profile",
        )?;
    }
    validate_bounded_multiline(
        base_prompt,
        WORKER_BASE_PROMPT_MAX_CHARS,
        "base_prompt",
        false,
    )?;
    if !(WORKER_MIN_TIMEOUT_SECONDS..=WORKER_MAX_TIMEOUT_SECONDS).contains(&default_timeout_seconds)
    {
        return Err(WorkerValidationError::invalid(format!(
            "default_timeout_seconds must be between {WORKER_MIN_TIMEOUT_SECONDS} and {WORKER_MAX_TIMEOUT_SECONDS}"
        )));
    }
    reject_credential_patterns(description, "description")?;
    reject_credential_patterns(base_prompt, "base_prompt")?;
    Ok(())
}

pub fn validate_worker_create(payload: &WorkerCreatePayload) -> Result<(), WorkerValidationError> {
    if let Some(id) = payload.worker_id.as_deref() {
        validate_worker_id(id)?;
    }
    validate_common_fields(
        &payload.name,
        &payload.description,
        &payload.target,
        &payload.env_selection,
        payload.sandbox_profile.as_deref(),
        &payload.base_prompt,
        payload.default_timeout_seconds,
    )
}

pub fn validate_worker_update(payload: &WorkerUpdatePayload) -> Result<(), WorkerValidationError> {
    validate_worker_id(&payload.worker_id)?;
    if payload.expected_revision == 0 {
        return Err(WorkerValidationError::invalid(
            "expected_revision must be >= 1",
        ));
    }
    validate_common_fields(
        &payload.name,
        &payload.description,
        &payload.target,
        &payload.env_selection,
        payload.sandbox_profile.as_deref(),
        &payload.base_prompt,
        payload.default_timeout_seconds,
    )
}

pub fn validate_worker_definition(def: &WorkerDefinition) -> Result<(), WorkerValidationError> {
    validate_worker_id(&def.worker_id)?;
    if def.revision == 0 {
        return Err(WorkerValidationError::invalid("revision must be >= 1"));
    }
    validate_common_fields(
        &def.name,
        &def.description,
        &def.target,
        &def.env_selection,
        def.sandbox_profile.as_deref(),
        &def.base_prompt,
        def.default_timeout_seconds,
    )
}

pub fn validate_worker_run(payload: &WorkerRunPayload) -> Result<(), WorkerValidationError> {
    validate_worker_id(&payload.worker_id)?;
    if let Some(work_ref) = &payload.work_ref {
        validate_worker_work_ref(work_ref)?;
    }
    if let Some(extra) = payload.extra_prompt.as_deref() {
        validate_bounded_multiline(extra, WORKER_EXTRA_PROMPT_MAX_CHARS, "extra_prompt", true)?;
        reject_credential_patterns(extra, "extra_prompt")?;
    }
    if let Some(sid) = payload.source_session_id.as_deref() {
        validate_non_empty_single_line(
            sid,
            WORKER_SOURCE_SESSION_ID_MAX_CHARS,
            "source_session_id",
        )?;
    }
    Ok(())
}

fn validate_non_empty_single_line(
    value: &str,
    max_chars: usize,
    field: &str,
) -> Result<(), WorkerValidationError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(WorkerValidationError::invalid(format!(
            "{field} must not be empty"
        )));
    }
    if trimmed.chars().count() > max_chars {
        return Err(WorkerValidationError::invalid(format!(
            "{field} must be at most {max_chars} characters"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(WorkerValidationError::invalid(format!(
            "{field} must not contain control characters"
        )));
    }
    Ok(())
}

fn validate_bounded_multiline(
    value: &str,
    max_chars: usize,
    field: &str,
    allow_empty: bool,
) -> Result<(), WorkerValidationError> {
    if !allow_empty && value.trim().is_empty() {
        return Err(WorkerValidationError::invalid(format!(
            "{field} must not be empty"
        )));
    }
    if value.chars().count() > max_chars {
        return Err(WorkerValidationError::invalid(format!(
            "{field} must be at most {max_chars} characters"
        )));
    }
    if value
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(WorkerValidationError::invalid(format!(
            "{field} must not contain forbidden control characters"
        )));
    }
    Ok(())
}

fn validate_absolute_path(path: &str, field: &str) -> Result<(), WorkerValidationError> {
    validate_non_empty_single_line(path, WORKER_PATH_MAX_CHARS, field)?;
    if !path.starts_with('/') {
        return Err(WorkerValidationError::invalid(format!(
            "{field} must be an absolute path starting with `/`"
        )));
    }
    if path.split('/').any(|seg| seg == "..") {
        return Err(WorkerValidationError::invalid(format!(
            "{field} must not contain `..` segments"
        )));
    }
    Ok(())
}

fn reject_credential_patterns(value: &str, field: &str) -> Result<(), WorkerValidationError> {
    for prefix in [
        "sk-",
        "ghp_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "AKIA",
    ] {
        if value.contains(prefix) {
            return Err(WorkerValidationError::invalid(format!(
                "raw credential pattern detected in {field}; store credentials in #170 ENV profiles"
            )));
        }
    }
    Ok(())
}
