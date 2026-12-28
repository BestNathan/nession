//! `skills` v1 — non-project, user-level Skills Management contracts (`#3251`).
//!
//! Every request binds to an exact Session incarnation (`session_id`,
//! `expected_instance_id`). Every response echoes the original `(session_id,
//! instance_id)` so in-flight operations never silently retarget after a
//! Session switch.
//!
//! This domain is strictly independent of `mcp_config`. Do not unify them
//! behind a generic resource schema, manager, trait, or wire unit.

use serde::{Deserialize, Serialize};

// ── Wire constants ──────────────────────────────────────────────────────

pub const WIRE_SERVER_SKILLS_ADAPTERS: &str = "server.skills.adapters";
pub const WIRE_AGENT_SKILLS_ADAPTERS: &str = "agent.skills.adapters";

pub const WIRE_SERVER_SKILLS_LIST: &str = "server.skills.list";
pub const WIRE_AGENT_SKILLS_LIST: &str = "agent.skills.list";

pub const WIRE_SERVER_SKILLS_GET: &str = "server.skills.get";
pub const WIRE_AGENT_SKILLS_GET: &str = "agent.skills.get";

pub const WIRE_SERVER_SKILLS_INSTALL: &str = "server.skills.install";
pub const WIRE_AGENT_SKILLS_INSTALL: &str = "agent.skills.install";

pub const WIRE_SERVER_SKILLS_UPDATE: &str = "server.skills.update";
pub const WIRE_AGENT_SKILLS_UPDATE: &str = "agent.skills.update";

pub const WIRE_SERVER_SKILLS_REMOVE: &str = "server.skills.remove";
pub const WIRE_AGENT_SKILLS_REMOVE: &str = "agent.skills.remove";

pub const WIRE_SERVER_SKILLS_FILES_LIST: &str = "server.skills.files-list";
pub const WIRE_AGENT_SKILLS_FILES_LIST: &str = "agent.skills.files-list";

pub const WIRE_SERVER_SKILLS_FILE_READ: &str = "server.skills.file-read";
pub const WIRE_AGENT_SKILLS_FILE_READ: &str = "agent.skills.file-read";

pub const WIRE_SERVER_SKILLS_SHARE_PREVIEW: &str = "server.skills.share-preview";
pub const WIRE_AGENT_SKILLS_SHARE_PREVIEW: &str = "agent.skills.share-preview";

pub const WIRE_SERVER_SKILLS_SHARE_APPLY: &str = "server.skills.share-apply";
pub const WIRE_AGENT_SKILLS_SHARE_APPLY: &str = "agent.skills.share-apply";

pub const WIRE_SERVER_SKILLS_SHARE_REMOVE: &str = "server.skills.share-remove";
pub const WIRE_AGENT_SKILLS_SHARE_REMOVE: &str = "agent.skills.share-remove";

pub const WIRE_SERVER_SKILLS_SHARE_RESYNC: &str = "server.skills.share-resync";
pub const WIRE_AGENT_SKILLS_SHARE_RESYNC: &str = "agent.skills.share-resync";

// ── Bounds ──────────────────────────────────────────────────────────────

pub const SKILL_MAX_NAME_CHARS: usize = 80;
pub const SKILL_MAX_FILES: usize = 256;
pub const SKILL_MAX_TOTAL_BYTES: u64 = 16 * 1024 * 1024;
pub const SKILL_MAX_FILE_READ_BYTES: usize = 512 * 1024;

// ── Core Domain Types ───────────────────────────────────────────────────

/// Built-in and extensible Skill adapter identifiers.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillAdapterId {
    Global,
    Claude,
    Codex,
    Agy,
}

impl SkillAdapterId {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
        }
    }
}

/// Availability state of a single Skill adapter on the owning Session's host.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillAdapterStatus {
    Available,
    ReadOnly,
    Unsupported,
    Unavailable,
    Error,
}

/// Observed share mode for a Skill instance.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillShareMode {
    Original,
    Native,
    Symlink,
    Copy,
}

/// Caller-requested share mode during preview/apply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillRequestedShareMode {
    Auto,
    Native,
    Symlink,
    Copy,
}

/// Ownership classification of a Skill instance.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillOwnership {
    Managed,
    External,
}

/// Distinct, typed failure vocabulary for Skills Management.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillErrorKind {
    InvalidRequest,
    InvalidName,
    PathTraversal,
    SymlinkCycle,
    SymlinkEscape,
    SessionNotFound,
    IncarnationMismatch,
    ContextUnavailable,
    SandboxUnsupported,
    AgentOffline,
    Timeout,
    AdapterUnsupported,
    ReadOnly,
    NotFound,
    AlreadyExists,
    Conflict,
    RevisionConflict,
    CopyModifiedConflict,
    DependentBindingsExist,
    ExternalConfirmationRequired,
    PreviewTokenInvalid,
    PreviewTokenExpired,
    MalformedSkill,
    GitInstallFailed,
    PermissionDenied,
    SizeLimitExceeded,
    IoError,
    Unsupported,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillError {
    pub kind: SkillErrorKind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<SkillAdapterId>,
}

impl SkillError {
    pub fn new(kind: SkillErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            adapter: None,
        }
    }

    pub fn for_adapter(
        kind: SkillErrorKind,
        adapter: SkillAdapterId,
        message: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            message: message.into(),
            adapter: Some(adapter),
        }
    }
}

/// Capabilities and resolved user-level location of a Skill adapter.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillAdapterInfo {
    pub id: SkillAdapterId,
    pub display_name: String,
    pub status: SkillAdapterStatus,
    pub root_path: String,
    pub readable: bool,
    pub writable: bool,
    pub native_discovers_global: bool,
    pub supported_share_modes: Vec<SkillShareMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Partial failure reported for one adapter without discarding healthy inventory.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillAdapterPartialError {
    pub adapter: SkillAdapterId,
    pub kind: SkillErrorKind,
    pub message: String,
}

/// Provenance recorded for a Skill instance (e.g. pinned Git install).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillProvenance {
    pub source_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_at: Option<String>,
}

/// Binding linking a source Skill instance to a shared target instance.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillBindingSummary {
    pub binding_id: String,
    pub source_adapter: SkillAdapterId,
    pub source_name: String,
    pub target_adapter: SkillAdapterId,
    pub target_name: String,
    pub mode: SkillShareMode,
    pub last_source_revision: String,
    pub last_target_revision: String,
    pub updated_at: String,
    #[serde(default)]
    pub source_drifted: bool,
    #[serde(default)]
    pub target_drifted: bool,
}

/// Summary of one concrete user-level Skill instance inside one adapter.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillInstanceSummary {
    /// Opaque ID scoped to `(agent_id, context_key, adapter, relative_name)`.
    pub instance_id: String,
    pub adapter: SkillAdapterId,
    pub name: String,
    pub description: String,
    pub directory_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
    pub mode: SkillShareMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_instance_id: Option<String>,
    pub ownership: SkillOwnership,
    pub readable: bool,
    pub writable: bool,
    pub revision: String,
    pub content_hash: String,
    #[serde(default)]
    pub is_symlink: bool,
    #[serde(default)]
    pub broken_symlink: bool,
    #[serde(default)]
    pub malformed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<SkillProvenance>,
    #[serde(default)]
    pub dependent_count: u32,
    #[serde(default)]
    pub name_conflict: bool,
    #[serde(default)]
    pub copy_out_of_sync: bool,
    #[serde(default)]
    pub copy_modified_locally: bool,
}

/// Group of Skill instances proven to share identity via same canonical physical
/// directory, observed symlink resolution, or explicit share binding.
/// Identical names or content hashes alone never merge instances.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillGroup {
    pub group_id: String,
    pub name: String,
    pub description: String,
    pub group_reason: String,
    #[serde(default)]
    pub name_conflict: bool,
    pub instances: Vec<SkillInstanceSummary>,
}

/// Affected location disclosed before editing a shared original or symlink.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillAffectedLocation {
    pub instance_id: String,
    pub adapter: SkillAdapterId,
    pub directory_path: String,
    pub mode: SkillShareMode,
}

/// Full detail for one concrete Skill instance.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillDetail {
    pub instance: SkillInstanceSummary,
    pub skill_md: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<SkillBindingSummary>,
    pub dependent_bindings: Vec<SkillBindingSummary>,
    pub affected_locations: Vec<SkillAffectedLocation>,
    pub file_count: u32,
    pub total_bytes: u64,
}

/// One entry returned by on-demand Skill file listing.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillFileEntry {
    pub relative_path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    #[serde(default)]
    pub is_symlink: bool,
}

/// Source descriptor for installing or creating a Skill.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SkillInstallSource {
    GitPinned {
        repo_url: String,
        commit_sha: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subdir: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    Inline {
        name: String,
        description: String,
        skill_md: String,
    },
}

/// Preview issued before applying a cross-adapter Skill share.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSharePreview {
    pub preview_token: String,
    pub expires_at: String,
    pub source_instance_id: String,
    pub source_adapter: SkillAdapterId,
    pub source_path: String,
    pub source_revision: String,
    pub target_adapter: SkillAdapterId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_path: Option<String>,
    pub requested_mode: SkillRequestedShareMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_mode: Option<SkillShareMode>,
    pub requires_write: bool,
    pub conflict: bool,
    pub consequences: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsupported_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_discovered_by: Option<Vec<SkillAdapterId>>,
}

// ── Wire Request / Response Payloads ────────────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsContextRequest {
    pub session_id: String,
    pub expected_instance_id: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsAdaptersResponse {
    pub session_id: String,
    pub instance_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_user: Option<String>,
    #[serde(default)]
    pub adapters: Vec<SkillAdapterInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<SkillError>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsListResponse {
    pub session_id: String,
    pub instance_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_user: Option<String>,
    #[serde(default)]
    pub adapters: Vec<SkillAdapterInfo>,
    #[serde(default)]
    pub groups: Vec<SkillGroup>,
    #[serde(default)]
    pub partial_errors: Vec<SkillAdapterPartialError>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<SkillError>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsGetRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub skill_instance_id: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsGetResponse {
    pub session_id: String,
    pub instance_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<SkillDetail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<SkillError>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsInstallRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub adapter: SkillAdapterId,
    pub source: SkillInstallSource,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsUpdateRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub skill_instance_id: String,
    pub expected_revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_md: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit_sha: Option<String>,
    #[serde(default)]
    pub confirm_external: bool,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsMutationResponse {
    pub session_id: String,
    pub instance_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<SkillDetail>,
    #[serde(default)]
    pub affected_locations: Vec<SkillAffectedLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<SkillError>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsRemoveRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub skill_instance_id: String,
    pub expected_revision: String,
    #[serde(default)]
    pub confirm_external: bool,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsRemoveResponse {
    pub session_id: String,
    pub instance_id: String,
    pub ok: bool,
    #[serde(default)]
    pub removed_link_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<SkillError>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsFilesListRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub skill_instance_id: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsFilesListResponse {
    pub session_id: String,
    pub instance_id: String,
    pub ok: bool,
    #[serde(default)]
    pub files: Vec<SkillFileEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<SkillError>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsFileReadRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub skill_instance_id: String,
    pub relative_path: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsFileReadResponse {
    pub session_id: String,
    pub instance_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<SkillError>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsSharePreviewRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub source_instance_id: String,
    pub target_adapter: SkillAdapterId,
    pub requested_mode: SkillRequestedShareMode,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsSharePreviewResponse {
    pub session_id: String,
    pub instance_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<SkillSharePreview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<SkillError>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsShareApplyRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub preview_token: String,
    pub idempotency_key: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsShareRemoveRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub skill_instance_id: String,
    pub expected_revision: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsShareResyncRequest {
    pub session_id: String,
    pub expected_instance_id: String,
    pub skill_instance_id: String,
    pub expected_revision: String,
}
