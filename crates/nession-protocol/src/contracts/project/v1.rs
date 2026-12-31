//! `project` contracts — first-class Project declaration (#3021) and unified
//! Project Location & Git Worktree isolation (#5787).
//!
//! A Project is a long-lived logical declaration of work resources and Session
//! presets. Its Locations unify both user-owned `Existing` host directories and
//! Agent-owned `Managed` persistent/EROFS Overlay workspaces under one
//! `loc-<uuid>` identity (`ProjectLocation`), with per-Location checkout policy
//! (`direct | worktree`, 3-level `root_protection`, external default worktree
//! root, `fetch_before_worktree`), live Agent observation, and 4-gate safe
//! worktree cleanup.
//!
//! Non-negotiable invariant: a `Managed` Location NEVER exposes its physical
//! host cache path on any Server or client contract.
//!
//! The validation in this module is the canonical one: the Server persists only
//! what these functions accept, and Web/App/CLI consumers reuse them instead of
//! inventing weaker checks. Error messages are deterministic because cases
//! assert them.

use serde::{Deserialize, Serialize};

use crate::contracts::image::v1::is_valid_image_digest;
use crate::contracts::session::v1::ManagedToolchainRequest;
use crate::contracts::workspace::v1::{is_valid_workspace_id, AgentWorkspaceStatus};

// ── Bounds ──────────────────────────────────────────────────────────────

/// Maximum Project name length, in Unicode scalar values.
pub const PROJECT_NAME_MAX_CHARS: usize = 120;
/// Maximum Project description length, in Unicode scalar values.
pub const PROJECT_DESCRIPTION_MAX_CHARS: usize = 2000;
/// Maximum number of Locations one Project may declare.
pub const PROJECT_LOCATION_LIMIT: usize = 64;
/// Maximum Location human name length, in Unicode scalar values.
pub const PROJECT_LOCATION_NAME_MAX_CHARS: usize = 120;
/// Maximum Agent id length, in Unicode scalar values.
pub const PROJECT_AGENT_ID_MAX_CHARS: usize = 128;
/// Maximum Existing Location path length, in Unicode scalar values.
pub const PROJECT_PATH_MAX_CHARS: usize = 4096;
/// Maximum `worktree_base_dir` length, in Unicode scalar values.
pub const PROJECT_WORKTREE_BASE_DIR_MAX_CHARS: usize = 4096;
/// Maximum Git worktree slug length, in Unicode scalar values.
pub const PROJECT_WORKTREE_SLUG_MAX_CHARS: usize = 96;
/// Maximum Git source repository URL length, in Unicode scalar values.
pub const PROJECT_REPOSITORY_URL_MAX_CHARS: usize = 2048;
/// Maximum Git source ref length (branch name or full commit SHA).
pub const PROJECT_REF_MAX_CHARS: usize = 255;
/// Maximum number of env profile ids in Session defaults.
pub const PROJECT_ENV_PROFILE_LIMIT: usize = 32;
/// Maximum env profile id length, in Unicode scalar values.
pub const PROJECT_ENV_PROFILE_ID_MAX_CHARS: usize = 128;
/// Maximum shell / sandbox policy reference length, in Unicode scalar values.
pub const PROJECT_DEFAULT_REF_MAX_CHARS: usize = 256;
/// Maximum number of ordered EROFS lower digests on a Managed Location.
pub const PROJECT_MANAGED_LOWER_LIMIT: usize = 16;

/// The prefix the Server gives every Project identity.
pub const PROJECT_ID_PREFIX: &str = "project-";
/// The prefix the Server gives every Project Location identity (#5787).
pub const LOCATION_ID_PREFIX: &str = "loc-";

// Namespace UUID (RFC 4122 DNS-like fixed seed) for deterministic legacy
// `{agent_id, path}` -> `loc-<uuidv5>` migration (#5787).
const LEGACY_LOCATION_NAMESPACE: [u8; 16] = [
    0x6e, 0x65, 0x73, 0x73, 0x69, 0x6f, 0x6e, 0x2d, 0x6c, 0x6f, 0x63, 0x2d, 0x76, 0x31, 0x00, 0x01,
];

// ── Core Types ──────────────────────────────────────────────────────────

/// Optional Git source for a Project.
///
/// `ref` is either a branch name or a full commit SHA. The Project only
/// declares the source; checking it out or cloning it is a separate capability.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSource {
    /// Repository the Project declares; checked out by a separate capability.
    pub repository_url: String,
    /// Branch name or full commit SHA the Project declares.
    #[serde(rename = "ref")]
    pub reference: String,
}

/// Default checkout mode for Sessions created on a Project Location (#5787).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocationCheckoutMode {
    /// Run directly in the Location's root directory.
    #[default]
    Direct,
    /// Isolate the Session inside a Git worktree.
    Worktree,
}

/// Three-level protection policy for direct checkouts of a Location's root (#5787).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RootProtection {
    /// Direct root checkouts are allowed without warning (backward-compatible default).
    #[default]
    None,
    /// Direct root checkouts are allowed with an advisory warning.
    Warn,
    /// Direct root checkouts are refused fail-closed; callers must use a worktree.
    ForbidDirect,
}

/// Checkout and Git worktree policy owned by one `ProjectLocation` (#5787).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocationCheckoutPolicy {
    /// Default checkout mode (`direct` for backward compatibility and non-Git dirs).
    #[serde(default)]
    pub default_mode: LocationCheckoutMode,
    /// Three-level direct-root checkout protection.
    #[serde(default)]
    pub root_protection: RootProtection,
    /// Optional override for where Nession-managed worktrees are created.
    /// Absent defaults to `~/.nession/worktrees/<location_id>/<slug>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_base_dir: Option<String>,
    /// Optional default base ref for new worktrees (e.g. `origin/main`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_base_ref: Option<String>,
    /// Whether `new_worktree` must run `git fetch` first and fail closed if it fails.
    #[serde(default)]
    pub fetch_before_worktree: bool,
}

/// Discriminated backing resource for a unified `ProjectLocation` (#5787).
///
/// `Managed` intentionally carries NO `path` field: a Managed Location's host
/// cache path is Agent-private and never crosses onto Server or client wires.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum LocationKind {
    /// User-owned host directory on an Agent. Deleting the Location or Project
    /// never deletes host bytes or worktrees.
    Existing {
        /// The Agent node that owns the referenced directory.
        agent_id: String,
        /// Absolute, user-owned directory path on that Agent.
        path: String,
    },
    /// Agent-owned persistent/EROFS Overlay Workspace (`ws_<uuid>`).
    /// Host cache path is strictly Agent-internal and never exposed here.
    Managed {
        /// The Agent node that owns the managed Workspace.
        agent_id: String,
        /// Opaque Agent-minted Workspace identity (`ws_<uuid>`).
        workspace_id: String,
        /// Ordered immutable EROFS lower digests (`sha256:<64 hex>`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        lower_digests: Vec<String>,
        /// Optional Base Runtime image digest (`sha256:<64 hex>`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_digest: Option<String>,
        /// Optional read-only toolchain artifacts (`/opt/<name>`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        toolchains: Vec<ManagedToolchainRequest>,
    },
}

impl LocationKind {
    /// The owning Agent ID for either Existing or Managed.
    pub fn agent_id(&self) -> &str {
        match self {
            Self::Existing { agent_id, .. } | Self::Managed { agent_id, .. } => agent_id.as_str(),
        }
    }

    /// The declared host path for an `Existing` Location, or `None` for `Managed`.
    pub fn existing_path(&self) -> Option<&str> {
        match self {
            Self::Existing { path, .. } => Some(path.as_str()),
            Self::Managed { .. } => None,
        }
    }

    /// The opaque `ws_<uuid>` identity for a `Managed` Location, or `None` for `Existing`.
    pub fn managed_workspace_id(&self) -> Option<&str> {
        match self {
            Self::Managed { workspace_id, .. } => Some(workspace_id.as_str()),
            Self::Existing { .. } => None,
        }
    }
}

/// One unified Project Location (`loc-<uuid>`, #5787).
///
/// Unifies user-owned `Existing` directories and Agent-owned `Managed`
/// persistent/EROFS Overlay workspaces under one Server-persisted sub-resource.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocation {
    /// Stable Server-minted identity (`loc-<uuid>`).
    pub location_id: String,
    /// Owning Project identity (`project-<uuid>`).
    pub project_id: String,
    /// Human-readable Location name.
    pub name: String,
    /// At most one Location per Project may be marked default.
    #[serde(default)]
    pub is_default: bool,
    /// Backing resource (`existing` or `managed`).
    pub kind: LocationKind,
    /// Checkout and Git worktree policy.
    #[serde(default)]
    pub checkout_policy: LocationCheckoutPolicy,
    /// Unix timestamp (seconds) when the Location was created.
    #[serde(default)]
    pub created_at: u64,
    /// Unix timestamp (seconds) of the last Location update.
    #[serde(default)]
    pub updated_at: u64,
}

impl ProjectLocation {
    /// Owning Agent ID.
    pub fn agent_id(&self) -> &str {
        self.kind.agent_id()
    }

    /// Declared host path when `Existing`; always `None` when `Managed`.
    pub fn existing_path(&self) -> Option<&str> {
        self.kind.existing_path()
    }

    /// Opaque `ws_<uuid>` identity when `Managed`; always `None` when `Existing`.
    pub fn managed_workspace_id(&self) -> Option<&str> {
        self.kind.managed_workspace_id()
    }

    /// Whether this Location is an `Existing` user-owned directory.
    pub fn is_existing(&self) -> bool {
        matches!(self.kind, LocationKind::Existing { .. })
    }

    /// Whether this Location is a `Managed` Agent-owned workspace.
    pub fn is_managed(&self) -> bool {
        matches!(self.kind, LocationKind::Managed { .. })
    }

    /// Construct a deterministic migrated `Existing` Location from legacy `{agent_id, path}`.
    pub fn from_legacy(
        project_id: &str,
        agent_id: impl Into<String>,
        path: impl Into<String>,
        is_default: bool,
        created_at: u64,
        updated_at: u64,
    ) -> Self {
        let agent_id = agent_id.into();
        let path = path.into();
        let location_id = deterministic_legacy_location_id(project_id, &agent_id, &path);
        let name = derive_location_name_from_path(&path);
        Self {
            location_id,
            project_id: project_id.to_string(),
            name,
            is_default,
            kind: LocationKind::Existing { agent_id, path },
            checkout_policy: LocationCheckoutPolicy::default(),
            created_at,
            updated_at,
        }
    }
}

/// Legacy `{ agent_id, path }` input accepted for backward-compatible Project
/// create/update payloads and lossless DB migration (#5787).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyProjectLocation {
    pub agent_id: String,
    pub path: String,
}

/// Unified draft input for creating/replacing a `ProjectLocation`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationDraft {
    /// Optional existing `loc-<uuid>` identity to preserve on whole-Project update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_id: Option<String>,
    /// Optional human name; derived from path or workspace_id when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    pub kind: LocationKind,
    #[serde(default)]
    pub checkout_policy: LocationCheckoutPolicy,
}

/// Input accepted in `ProjectCreatePayload.locations` / `ProjectUpdatePayload.locations`.
///
/// Accepts both the unified `ProjectLocationDraft` shape and the legacy
/// `{ agent_id, path }` shape so existing callers migrate seamlessly.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ProjectLocationInput {
    Unified(ProjectLocationDraft),
    Legacy(LegacyProjectLocation),
}

impl ProjectLocationInput {
    /// Build a legacy `Existing` input.
    pub fn legacy(agent_id: impl Into<String>, path: impl Into<String>) -> Self {
        Self::Legacy(LegacyProjectLocation {
            agent_id: agent_id.into(),
            path: path.into(),
        })
    }
}

/// Optional defaults a new Session created in this Project should start from.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSessionDefaults {
    /// Preferred shell reference for new Sessions, when the Project declares one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// Server env file names applied at create time when the request selects
    /// no env files. An explicit request selection takes precedence, and the
    /// resulting binding belongs to the Session, not the Project.
    #[serde(default)]
    pub env_profile_ids: Vec<String>,
    /// Preferred Sandbox policy reference for new Sessions, when declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_policy_ref: Option<String>,
}

fn default_project_revision() -> u64 {
    1
}

/// Distinguish an explicit `null` patch field from an omitted one.
fn deserialize_patch_field<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: serde::Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Partial Project metadata update (`#5820`).
///
/// Deliberately excludes `locations` so metadata edits can never wipe
/// Locations. For nullable fields (`description`, `source`,
/// `session_defaults`, `image_digest`): omitted preserves, explicit `null`
/// clears, and a supplied value replaces.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectPatch {
    /// Replacement Project name (1..=120 chars, no control chars); omitted preserves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Omitted preserves, explicit `null` clears, a string replaces (<=2000 chars).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_patch_field"
    )]
    pub description: Option<Option<String>>,
    /// Omitted preserves, explicit `null` clears, a value replaces.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_patch_field"
    )]
    pub source: Option<Option<ProjectSource>>,
    /// Omitted preserves, explicit `null` clears, a value replaces.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_patch_field"
    )]
    pub session_defaults: Option<Option<ProjectSessionDefaults>>,
    /// Omitted preserves, explicit `null` clears, a digest replaces.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_patch_field"
    )]
    pub image_digest: Option<Option<String>>,
}

impl ProjectPatch {
    /// Whether no mutable metadata field was specified.
    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.description.is_none()
            && self.source.is_none()
            && self.session_defaults.is_none()
            && self.image_digest.is_none()
    }
}

/// A persisted Project as list/detail reads return it.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    /// Stable Server-minted identity (`project-<uuid>`).
    pub project_id: String,
    /// Monotonic Server-owned optimistic-concurrency revision (starts at 1,
    /// incremented atomically on every Project or Project Location mutation).
    #[serde(default = "default_project_revision")]
    #[cfg_attr(feature = "codegen", ts(as = "Option<u64>", optional))]
    pub revision: u64,
    /// Human-readable Project name.
    pub name: String,
    /// Optional free-text description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional Git source declaration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ProjectSource>,
    /// Unified Existing & Managed Locations the Project declares; may be empty.
    #[serde(default)]
    pub locations: Vec<ProjectLocation>,
    /// Optional Session presets applied at create time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_defaults: Option<ProjectSessionDefaults>,
    /// Immutable digest reference to an EROFS image artifact.
    ///
    /// The artifact belongs to the global Image Manager. A Project never owns
    /// the blob bytes, and deleting the Project never deletes shared content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_digest: Option<String>,
    /// Unix timestamp (seconds) when the Server created the declaration.
    pub created_at: u64,
    /// Unix timestamp (seconds) of the last declaration update.
    pub updated_at: u64,
}

// ── Observation & Worktree Types (#5787) ────────────────────────────────

/// Live availability of a `ProjectLocation` observed from its owning Agent.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocationAvailability {
    Verified,
    Missing,
    NotADirectory,
    AgentOffline,
    PermissionDenied,
}

/// Ownership classification for a Git worktree discovered under a Location.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeOwnership {
    /// Created by Nession under the Location's authorized `worktree_base_dir`.
    NessionManaged,
    /// Pre-existing worktree that one or more Nession Sessions attached to.
    AttachedExisting,
    /// Discovered via `git worktree list --porcelain` with no Nession management.
    ExternalDiscovered,
}

/// Cleanup policy when a Session bound to a worktree terminates.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeCleanupPolicy {
    /// Always keep the worktree after Session termination.
    #[default]
    Retain,
    /// Remove only when `nession_managed` and ALL 4 safety gates pass.
    RemoveIfCleanOnKill,
}

/// Result status of a 4-gate safe worktree removal attempt.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeRemovalStatus {
    Removed,
    RetainedActiveSibling,
    RetainedDirty,
    RetainedUnpushed,
    PathEscape,
    NotManaged,
}

/// One Git worktree observed under a Location via `git worktree list --porcelain`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedWorktree {
    pub worktree_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
    #[serde(default)]
    pub detached: bool,
    #[serde(default)]
    pub bare: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prunable: Option<String>,
    #[serde(default)]
    pub dirty: bool,
    #[serde(default)]
    pub unpushed: bool,
    pub ownership: WorktreeOwnership,
    /// Live Nession Session IDs bound to this worktree (`1:N`).
    #[serde(default)]
    pub bound_session_ids: Vec<String>,
}

/// Live Git topology for an `Existing` Location.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocationGitTopology {
    pub is_git_repo: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub common_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_branch: Option<String>,
    #[serde(default)]
    pub dirty: bool,
    #[serde(default)]
    pub worktrees: Vec<ObservedWorktree>,
}

/// Live Agent-observed telemetry for a `Managed` Location.
///
/// Strictly omits the physical host cache path.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocationManagedTelemetry {
    pub workspace_id: String,
    pub status: AgentWorkspaceStatus,
    #[serde(default)]
    pub mounted: bool,
    #[serde(default)]
    pub lease_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_bytes: Option<u64>,
    #[serde(default)]
    pub lower_digests: Vec<String>,
    #[serde(default)]
    pub overlay_storage: bool,
    #[serde(default)]
    pub consumers: Vec<String>,
}

/// Live observation of one `ProjectLocation` (never cached as truth in Server DB).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationObservation {
    pub location_id: String,
    pub availability: LocationAvailability,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<LocationGitTopology>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed: Option<LocationManagedTelemetry>,
    pub observed_at: u64,
}

// ── Project CRUD Payloads ───────────────────────────────────────────────

/// `server.project.list`'s request — empty.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectListPayload {}

/// `server.project.list`'s reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectListResponsePayload {
    pub projects: Vec<Project>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `server.project.get`'s request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectGetPayload {
    pub project_id: String,
}

/// `server.project.get`'s reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectGetResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<Project>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

/// `server.project.create`'s request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCreatePayload {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ProjectSource>,
    #[serde(default)]
    pub locations: Vec<ProjectLocationInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_defaults: Option<ProjectSessionDefaults>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_digest: Option<String>,
    /// Optional caller-generated UUID idempotency key (#5820).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// `server.project.create`'s reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCreateResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<Project>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replayed: Option<bool>,
}

/// `server.project.update`'s request.
///
/// Supports both legacy whole-Project replacement (`name` + `locations` +
/// optional fields) and guarded partial metadata patching (`patch` +
/// `expected_revision`, deliberately excluding `locations`, #5820).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectUpdatePayload {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ProjectSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locations: Option<Vec<ProjectLocationInput>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_defaults: Option<ProjectSessionDefaults>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_digest: Option<String>,
    /// Optional optimistic-concurrency precondition read from `Project.revision` (#5820).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    /// Optional partial metadata patch (cannot be combined with legacy whole-replace fields; never touches `locations`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<ProjectPatch>,
}

/// `server.project.update`'s reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectUpdateResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<Project>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// `server.project.delete`'s request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDeletePayload {
    pub project_id: String,
}

/// `server.project.delete`'s reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDeleteResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

// ── Server Project Location & Worktree Units (#5787) ────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationListPayload {
    pub project_id: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationListResponsePayload {
    pub success: bool,
    #[serde(default)]
    pub locations: Vec<ProjectLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationGetPayload {
    pub project_id: String,
    pub location_id: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationGetResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<ProjectLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationCreatePayload {
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    pub kind: LocationKind,
    #[serde(default)]
    pub checkout_policy: LocationCheckoutPolicy,
    /// Optional optimistic-concurrency precondition read from `Project.revision` (#5820).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    /// Optional caller-generated UUID idempotency key (#5820).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationCreateResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<ProjectLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replayed: Option<bool>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationUpdatePayload {
    pub project_id: String,
    pub location_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    pub kind: LocationKind,
    #[serde(default)]
    pub checkout_policy: LocationCheckoutPolicy,
    /// Optional optimistic-concurrency precondition read from `Project.revision` (#5820).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationUpdateResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<ProjectLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationDeletePayload {
    pub project_id: String,
    pub location_id: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationDeleteResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationObservePayload {
    pub project_id: String,
    pub location_id: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationObserveResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation: Option<ProjectLocationObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationWorktreeListPayload {
    pub project_id: String,
    pub location_id: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationWorktreeListResponsePayload {
    pub success: bool,
    #[serde(default)]
    pub worktrees: Vec<ObservedWorktree>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationWorktreeCreatePayload {
    pub project_id: String,
    pub location_id: String,
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationWorktreeCreateResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<ObservedWorktree>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationWorktreeRemovePayload {
    pub project_id: String,
    pub location_id: String,
    pub worktree_path: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocationWorktreeRemoveResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<WorktreeRemovalStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

// ── Agent Location & Worktree Units (#5787) ─────────────────────────────

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLocationObservePayload {
    pub request_id: String,
    pub location_id: String,
    pub kind: LocationKind,
    #[serde(default)]
    pub checkout_policy: LocationCheckoutPolicy,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLocationWorktreeListPayload {
    pub request_id: String,
    pub location_id: String,
    pub path: String,
    #[serde(default)]
    pub checkout_policy: LocationCheckoutPolicy,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLocationWorktreeCreatePayload {
    pub request_id: String,
    pub location_id: String,
    pub location_path: String,
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    #[serde(default)]
    pub checkout_policy: LocationCheckoutPolicy,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLocationWorktreeRemovePayload {
    pub request_id: String,
    pub location_id: String,
    pub location_path: String,
    pub worktree_path: String,
    pub ownership: WorktreeOwnership,
    #[serde(default)]
    pub checkout_policy: LocationCheckoutPolicy,
    /// Server-verified count of active sibling Sessions still bound to this worktree.
    #[serde(default)]
    pub active_sibling_session_count: u32,
    /// Optional rollback flag used only when Session creation failed right
    /// after `worktree.create` created an empty worktree.
    #[serde(default)]
    pub rollback_empty_create: bool,
    /// Optional branch created specifically for a rolled-back Session create.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback_branch: Option<String>,
    /// Base SHA recorded at create time (used by Gate 3 when no remote ref
    /// contains a freshly created zero-commit worktree).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha: Option<String>,
}

// ── Validation ──────────────────────────────────────────────────────────

/// A deterministic validation failure naming the offending value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectValidationError {
    EmptyName,
    NameTooLong { max: usize },
    NameHasControlCharacters,
    DescriptionTooLong { max: usize },
    DescriptionHasControlCharacters,
    EmptyRepositoryUrl,
    RepositoryUrlTooLong { max: usize },
    RepositoryUrlInvalid,
    EmptySourceRef,
    SourceRefTooLong { max: usize },
    SourceRefInvalid,
    EmptyAgentId { index: usize },
    AgentIdTooLong { index: usize, max: usize },
    AgentIdHasControlCharacters { index: usize },
    EmptyLocationPath { index: usize },
    LocationPathTooLong { index: usize, max: usize },
    LocationPathMustBeAbsolute { index: usize },
    LocationPathHasParentSegment { index: usize },
    LocationPathHasControlCharacters { index: usize },
    TooManyLocations { max: usize },
    DuplicateLocation { index: usize },
    MultipleDefaultLocations,
    InvalidLocationId,
    EmptyLocationName,
    LocationNameTooLong { max: usize },
    LocationNameHasControlCharacters,
    InvalidWorkspaceId { index: usize },
    TooManyManagedLowers { index: usize, max: usize },
    DuplicateManagedLower { index: usize },
    InvalidManagedLowerDigest { index: usize },
    InvalidManagedBaseDigest { index: usize },
    InvalidWorktreeBaseDir,
    InvalidDefaultBaseRef,
    InvalidWorktreeBranch,
    InvalidWorktreeSlug,
    TooManyEnvProfiles { max: usize },
    EmptyEnvProfileId { index: usize },
    EnvProfileIdTooLong { index: usize, max: usize },
    EnvProfileIdHasControlCharacters { index: usize },
    DuplicateEnvProfileId { index: usize },
    EnvProfileIdInvalid { index: usize },
    EmptyDefaultRef { field: &'static str },
    DefaultRefTooLong { field: &'static str, max: usize },
    DefaultRefHasControlCharacters { field: &'static str },
    InvalidImageDigest,
    InvalidProjectId,
}

impl ProjectValidationError {
    /// One deterministic sentence naming the offending value and its bound.
    pub fn message(&self) -> String {
        match self {
            Self::EmptyName => "project name must not be empty".to_string(),
            Self::NameTooLong { max } => {
                format!("project name must be at most {max} characters")
            }
            Self::NameHasControlCharacters => {
                "project name contains forbidden control characters".to_string()
            }
            Self::DescriptionTooLong { max } => {
                format!("project description must be at most {max} characters")
            }
            Self::DescriptionHasControlCharacters => {
                "project description contains forbidden control characters".to_string()
            }
            Self::EmptyRepositoryUrl => "repository_url must not be empty".to_string(),
            Self::RepositoryUrlTooLong { max } => {
                format!("repository_url must be at most {max} characters")
            }
            Self::RepositoryUrlInvalid => {
                "repository_url must be an https, ssh or git URL, or a user@host:path form"
                    .to_string()
            }
            Self::EmptySourceRef => "source ref must not be empty".to_string(),
            Self::SourceRefTooLong { max } => {
                format!("source ref must be at most {max} characters")
            }
            Self::SourceRefInvalid => "source ref is not a valid branch or commit".to_string(),
            Self::EmptyAgentId { index } => {
                format!("location {} agent_id must not be empty", index + 1)
            }
            Self::AgentIdTooLong { index, max } => {
                format!(
                    "location {} agent_id must be at most {max} characters",
                    index + 1
                )
            }
            Self::AgentIdHasControlCharacters { index } => {
                format!(
                    "location {} agent_id contains forbidden control characters",
                    index + 1
                )
            }
            Self::EmptyLocationPath { index } => {
                format!("location {} path must not be empty", index + 1)
            }
            Self::LocationPathTooLong { index, max } => {
                format!(
                    "location {} path must be at most {max} characters",
                    index + 1
                )
            }
            Self::LocationPathMustBeAbsolute { index } => {
                format!("location {} path must be absolute", index + 1)
            }
            Self::LocationPathHasParentSegment { index } => {
                format!("location {} path must not contain '..'", index + 1)
            }
            Self::LocationPathHasControlCharacters { index } => {
                format!(
                    "location {} path contains forbidden control characters",
                    index + 1
                )
            }
            Self::TooManyLocations { max } => {
                format!("at most {max} locations are allowed")
            }
            Self::DuplicateLocation { index } => {
                format!("location {} duplicates an earlier location", index + 1)
            }
            Self::MultipleDefaultLocations => {
                "at most one location per project may be marked as default".to_string()
            }
            Self::InvalidLocationId => {
                "location_id is not a valid loc-<uuid> identity".to_string()
            }
            Self::EmptyLocationName => "location name must not be empty".to_string(),
            Self::LocationNameTooLong { max } => {
                format!("location name must be at most {max} characters")
            }
            Self::LocationNameHasControlCharacters => {
                "location name contains forbidden control characters".to_string()
            }
            Self::InvalidWorkspaceId { index } => {
                format!(
                    "location {} managed workspace_id must be a valid ws_<uuid> identity",
                    index + 1
                )
            }
            Self::TooManyManagedLowers { index, max } => {
                format!(
                    "location {} managed lower_digests must contain at most {max} entries",
                    index + 1
                )
            }
            Self::DuplicateManagedLower { index } => {
                format!(
                    "location {} managed lower_digests contains a duplicate digest",
                    index + 1
                )
            }
            Self::InvalidManagedLowerDigest { index } => {
                format!(
                    "location {} managed lower_digests must contain sha256:<64 lowercase hex> digests",
                    index + 1
                )
            }
            Self::InvalidManagedBaseDigest { index } => {
                format!(
                    "location {} managed base_digest must be a sha256:<64 lowercase hex> digest",
                    index + 1
                )
            }
            Self::InvalidWorktreeBaseDir => {
                "worktree_base_dir must be non-empty, free of control characters, and must not contain '..'"
                    .to_string()
            }
            Self::InvalidDefaultBaseRef => {
                "default_base_ref must be a valid Git ref without whitespace, control characters, leading '-', or '..'"
                    .to_string()
            }
            Self::InvalidWorktreeBranch => {
                "worktree branch must be a valid Git branch name".to_string()
            }
            Self::InvalidWorktreeSlug => {
                "worktree slug must contain only lowercase ASCII letters, digits, '.', '_' or '-'"
                    .to_string()
            }
            Self::TooManyEnvProfiles { max } => {
                format!("at most {max} env profile ids are allowed")
            }
            Self::EmptyEnvProfileId { index } => {
                format!("env profile id {} must not be empty", index + 1)
            }
            Self::EnvProfileIdTooLong { index, max } => {
                format!(
                    "env profile id {} must be at most {max} characters",
                    index + 1
                )
            }
            Self::EnvProfileIdHasControlCharacters { index } => {
                format!(
                    "env profile id {} contains forbidden control characters",
                    index + 1
                )
            }
            Self::DuplicateEnvProfileId { index } => {
                format!("env profile id {} duplicates an earlier id", index + 1)
            }
            Self::EnvProfileIdInvalid { index } => {
                format!(
                    "env profile id {} must not contain path separators or '..'",
                    index + 1
                )
            }
            Self::EmptyDefaultRef { field } => format!("{field} must not be empty"),
            Self::DefaultRefTooLong { field, max } => {
                format!("{field} must be at most {max} characters")
            }
            Self::DefaultRefHasControlCharacters { field } => {
                format!("{field} contains forbidden control characters")
            }
            Self::InvalidImageDigest => {
                "image_digest must be a sha256:<64 lowercase hex> digest".to_string()
            }
            Self::InvalidProjectId => "project_id is not a valid Project identity".to_string(),
        }
    }
}

impl std::fmt::Display for ProjectValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for ProjectValidationError {}

/// A validated, normalized Location draft ready to persist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedProjectLocation {
    /// Preserved `loc-<uuid>` when supplied on update or derived for legacy rows;
    /// `None` lets the Server mint a fresh `loc-<uuid>`.
    pub location_id: Option<String>,
    pub name: String,
    pub is_default: bool,
    pub kind: LocationKind,
    pub checkout_policy: LocationCheckoutPolicy,
}

/// The normalized mutable fields a successful create/update persists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedProject {
    pub name: String,
    pub description: Option<String>,
    pub source: Option<ProjectSource>,
    pub locations: Vec<NormalizedProjectLocation>,
    pub session_defaults: Option<ProjectSessionDefaults>,
    pub image_digest: Option<String>,
}

fn trimmed_nonempty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn has_control_characters(value: &str) -> bool {
    value.chars().any(|c| c.is_ascii_control())
}

fn has_forbidden_description_character(value: &str) -> bool {
    value
        .chars()
        .any(|c| c.is_ascii_control() && !matches!(c, '\n' | '\r' | '\t'))
}

fn is_absolute_portable_path(path: &str) -> bool {
    if path.starts_with('/') {
        return true;
    }
    let mut chars = path.chars();
    matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(drive), Some(':'), Some('/' | '\\')) if drive.is_ascii_alphabetic()
    )
}

fn has_parent_directory_segment(path: &str) -> bool {
    path.split(['/', '\\']).any(|segment| segment == "..")
}

fn is_valid_repository_url(url: &str) -> bool {
    if url.chars().any(char::is_whitespace) {
        return false;
    }
    for scheme in ["https://", "ssh://", "git://"] {
        if let Some(rest) = url.strip_prefix(scheme) {
            let host = rest.split(['/', ':']).next().unwrap_or_default();
            return !host.is_empty();
        }
    }
    let Some((user_host, repo_path)) = url.split_once(':') else {
        return false;
    };
    let Some((user, host)) = user_host.split_once('@') else {
        return false;
    };
    !user.is_empty() && !host.is_empty() && !host.contains(['/', '\\']) && !repo_path.is_empty()
}

fn is_valid_source_ref(reference: &str) -> bool {
    if reference.is_empty()
        || reference.chars().any(char::is_whitespace)
        || reference.contains("..")
        || reference.contains("@{")
        || reference.contains("//")
        || reference == "@"
        || reference.starts_with('/')
        || reference.starts_with('.')
        || reference.starts_with('-')
        || reference.ends_with('/')
        || reference.ends_with('.')
        || reference.ends_with(".lock")
    {
        return false;
    }
    !reference
        .chars()
        .any(|c| matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
}

fn is_lowercase_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(index, byte)| {
        if matches!(index, 8 | 13 | 18 | 23) {
            *byte == b'-'
        } else {
            byte.is_ascii_digit() || (b'a'..=b'f').contains(byte)
        }
    })
}

/// Whether `value` is a `project-<uuid>` identity the Server could have minted.
pub fn is_valid_project_id(value: &str) -> bool {
    value
        .strip_prefix(PROJECT_ID_PREFIX)
        .is_some_and(is_lowercase_uuid)
}

/// Whether `value` is a `loc-<uuid>` identity the Server could have minted (#5787).
pub fn is_valid_location_id(value: &str) -> bool {
    value
        .strip_prefix(LOCATION_ID_PREFIX)
        .is_some_and(is_lowercase_uuid)
}

/// Whether `name` is a syntactically valid Server ENV filename (e.g. `base.env`).
///
/// Enforced fail-closed by MCP Project write tools (`#5820`). Rejects empty
/// names, names exceeding [`PROJECT_ENV_PROFILE_ID_MAX_CHARS`], whitespace or
/// control characters, path separators or `..`, and names without a non-empty
/// `.env` suffix.
pub fn is_valid_env_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() > 4
        && name.ends_with(".env")
        && name.chars().count() <= PROJECT_ENV_PROFILE_ID_MAX_CHARS
        && !has_control_characters(name)
        && !name.chars().any(char::is_whitespace)
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
}

/// Deterministic RFC 4122 UUIDv5-shaped `loc-<uuid>` identity for migrating
/// legacy `{ agent_id, path }` rows losslessly (#5787).
pub fn deterministic_legacy_location_id(project_id: &str, agent_id: &str, path: &str) -> String {
    let mut input = Vec::with_capacity(16 + project_id.len() + agent_id.len() + path.len() + 2);
    input.extend_from_slice(&LEGACY_LOCATION_NAMESPACE);
    input.extend_from_slice(project_id.as_bytes());
    input.push(0);
    input.extend_from_slice(agent_id.as_bytes());
    input.push(0);
    input.extend_from_slice(path.as_bytes());
    let digest = sha1_bytes(&input);
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    // Set version 5 (0101) and RFC 4122 variant (10xx).
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{LOCATION_ID_PREFIX}{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5],
        bytes[6], bytes[7],
        bytes[8], bytes[9],
        bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

/// Minimal FIPS 180-4 SHA-1 used only for deterministic RFC 4122 UUIDv5 IDs
/// (zero extra crate dependencies in `nession-protocol`).
fn sha1_bytes(message: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xefcd_ab89;
    let mut h2: u32 = 0x98ba_dcfe;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xc3d2_e1f0;

    let bit_len = (message.len() as u64).wrapping_mul(8);
    let mut padded = message.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (slot, word) in w.iter_mut().zip(chunk.chunks_exact(4)) {
            if let Ok(bytes) = <[u8; 4]>::try_from(word) {
                *slot = u32::from_be_bytes(bytes);
            }
        }
        for i in 16..80 {
            let mixed = w.get(i - 3).copied().unwrap_or(0)
                ^ w.get(i - 8).copied().unwrap_or(0)
                ^ w.get(i - 14).copied().unwrap_or(0)
                ^ w.get(i - 16).copied().unwrap_or(0);
            if let Some(slot) = w.get_mut(i) {
                *slot = mixed.rotate_left(1);
            }
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5a82_7999),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

/// Derive a safe display name from an Existing Location's path.
pub fn derive_location_name_from_path(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let segment = trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty() && *s != "." && *s != "..");
    segment.unwrap_or("root").to_string()
}

/// Validate and normalize a [`LocationCheckoutPolicy`] (#5787).
pub fn validate_checkout_policy(
    policy: &LocationCheckoutPolicy,
) -> Result<LocationCheckoutPolicy, ProjectValidationError> {
    let worktree_base_dir = match policy.worktree_base_dir.as_deref() {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty()
                || has_control_characters(trimmed)
                || trimmed.chars().count() > PROJECT_WORKTREE_BASE_DIR_MAX_CHARS
                || has_parent_directory_segment(trimmed)
            {
                return Err(ProjectValidationError::InvalidWorktreeBaseDir);
            }
            Some(trimmed.to_string())
        }
    };

    let default_base_ref = match policy.default_base_ref.as_deref() {
        None => None,
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty()
                || has_control_characters(trimmed)
                || trimmed.chars().count() > PROJECT_REF_MAX_CHARS
                || !is_valid_source_ref(trimmed)
            {
                return Err(ProjectValidationError::InvalidDefaultBaseRef);
            }
            Some(trimmed.to_string())
        }
    };

    Ok(LocationCheckoutPolicy {
        default_mode: policy.default_mode,
        root_protection: policy.root_protection,
        worktree_base_dir,
        default_base_ref,
        fetch_before_worktree: policy.fetch_before_worktree,
    })
}

/// Validate a Git branch name requested for worktree creation (#5787).
pub fn validate_worktree_branch(branch: &str) -> Result<String, ProjectValidationError> {
    let trimmed = branch.trim();
    if trimmed.is_empty()
        || has_control_characters(trimmed)
        || trimmed.chars().count() > PROJECT_REF_MAX_CHARS
        || !is_valid_source_ref(trimmed)
    {
        return Err(ProjectValidationError::InvalidWorktreeBranch);
    }
    Ok(trimmed.to_string())
}

/// Validate/normalize a worktree directory slug (`[a-z0-9._-]`, bounded) (#5787).
pub fn validate_worktree_slug(slug: &str) -> Result<String, ProjectValidationError> {
    let trimmed = slug.trim().to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.chars().count() > PROJECT_WORKTREE_SLUG_MAX_CHARS
        || !trimmed.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
    {
        return Err(ProjectValidationError::InvalidWorktreeSlug);
    }
    Ok(trimmed)
}

/// Validate one [`LocationKind`] at index `index`.
pub fn validate_location_kind(
    index: usize,
    kind: &LocationKind,
) -> Result<LocationKind, ProjectValidationError> {
    match kind {
        LocationKind::Existing { agent_id, path } => {
            let agent_id = validate_agent_id(index, agent_id)?;
            if path.is_empty() {
                return Err(ProjectValidationError::EmptyLocationPath { index });
            }
            if has_control_characters(path) {
                return Err(ProjectValidationError::LocationPathHasControlCharacters { index });
            }
            if path.chars().count() > PROJECT_PATH_MAX_CHARS {
                return Err(ProjectValidationError::LocationPathTooLong {
                    index,
                    max: PROJECT_PATH_MAX_CHARS,
                });
            }
            if !is_absolute_portable_path(path) {
                return Err(ProjectValidationError::LocationPathMustBeAbsolute { index });
            }
            if has_parent_directory_segment(path) {
                return Err(ProjectValidationError::LocationPathHasParentSegment { index });
            }
            Ok(LocationKind::Existing {
                agent_id,
                path: path.clone(),
            })
        }
        LocationKind::Managed {
            agent_id,
            workspace_id,
            lower_digests,
            base_digest,
            toolchains,
        } => {
            let agent_id = validate_agent_id(index, agent_id)?;
            let workspace_id = workspace_id.trim();
            if !is_valid_workspace_id(workspace_id) {
                return Err(ProjectValidationError::InvalidWorkspaceId { index });
            }
            if lower_digests.len() > PROJECT_MANAGED_LOWER_LIMIT {
                return Err(ProjectValidationError::TooManyManagedLowers {
                    index,
                    max: PROJECT_MANAGED_LOWER_LIMIT,
                });
            }
            let mut normalized_lowers = Vec::with_capacity(lower_digests.len());
            for digest in lower_digests {
                let d = digest.trim();
                if !is_valid_image_digest(d) {
                    return Err(ProjectValidationError::InvalidManagedLowerDigest { index });
                }
                if normalized_lowers.iter().any(|existing| existing == d) {
                    return Err(ProjectValidationError::DuplicateManagedLower { index });
                }
                normalized_lowers.push(d.to_string());
            }
            let base_digest = trimmed_nonempty(base_digest.as_deref());
            if let Some(d) = &base_digest {
                if !is_valid_image_digest(d) {
                    return Err(ProjectValidationError::InvalidManagedBaseDigest { index });
                }
            }
            let mut normalized_toolchains = Vec::with_capacity(toolchains.len());
            for tc in toolchains {
                let d = tc.digest.trim();
                if !is_valid_image_digest(d) {
                    return Err(ProjectValidationError::InvalidManagedLowerDigest { index });
                }
                normalized_toolchains.push(ManagedToolchainRequest {
                    digest: d.to_string(),
                    target: trimmed_nonempty(tc.target.as_deref()),
                });
            }
            Ok(LocationKind::Managed {
                agent_id,
                workspace_id: workspace_id.to_string(),
                lower_digests: normalized_lowers,
                base_digest,
                toolchains: normalized_toolchains,
            })
        }
    }
}

fn validate_agent_id(index: usize, raw: &str) -> Result<String, ProjectValidationError> {
    let agent_id = raw.trim();
    if agent_id.is_empty() {
        return Err(ProjectValidationError::EmptyAgentId { index });
    }
    if has_control_characters(agent_id) || agent_id.chars().any(char::is_whitespace) {
        return Err(ProjectValidationError::AgentIdHasControlCharacters { index });
    }
    if agent_id.chars().count() > PROJECT_AGENT_ID_MAX_CHARS {
        return Err(ProjectValidationError::AgentIdTooLong {
            index,
            max: PROJECT_AGENT_ID_MAX_CHARS,
        });
    }
    Ok(agent_id.to_string())
}

fn normalize_location_name(
    raw: Option<&str>,
    kind: &LocationKind,
) -> Result<String, ProjectValidationError> {
    let name = match raw {
        Some(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err(ProjectValidationError::EmptyLocationName);
            }
            if has_control_characters(trimmed) {
                return Err(ProjectValidationError::LocationNameHasControlCharacters);
            }
            if trimmed.chars().count() > PROJECT_LOCATION_NAME_MAX_CHARS {
                return Err(ProjectValidationError::LocationNameTooLong {
                    max: PROJECT_LOCATION_NAME_MAX_CHARS,
                });
            }
            trimmed.to_string()
        }
        None => match kind {
            LocationKind::Existing { path, .. } => derive_location_name_from_path(path),
            LocationKind::Managed { workspace_id, .. } => workspace_id.clone(),
        },
    };
    Ok(name)
}

/// Validate a standalone Location create/update draft.
pub fn validate_location_draft(
    location_id: Option<&str>,
    name: Option<&str>,
    is_default: bool,
    kind: &LocationKind,
    checkout_policy: &LocationCheckoutPolicy,
) -> Result<NormalizedProjectLocation, ProjectValidationError> {
    let location_id = match trimmed_nonempty(location_id) {
        Some(id) => {
            if !is_valid_location_id(&id) {
                return Err(ProjectValidationError::InvalidLocationId);
            }
            Some(id)
        }
        None => None,
    };
    let kind = validate_location_kind(0, kind)?;
    let name = normalize_location_name(name, &kind)?;
    let checkout_policy = validate_checkout_policy(checkout_policy)?;
    Ok(NormalizedProjectLocation {
        location_id,
        name,
        is_default,
        kind,
        checkout_policy,
    })
}

fn normalize_default_ref(
    field: &'static str,
    value: Option<&str>,
) -> Result<Option<String>, ProjectValidationError> {
    let Some(value) = trimmed_nonempty(value) else {
        return Ok(None);
    };
    if has_control_characters(&value) {
        return Err(ProjectValidationError::DefaultRefHasControlCharacters { field });
    }
    if value.chars().count() > PROJECT_DEFAULT_REF_MAX_CHARS {
        return Err(ProjectValidationError::DefaultRefTooLong {
            field,
            max: PROJECT_DEFAULT_REF_MAX_CHARS,
        });
    }
    Ok(Some(value))
}

/// Validate and normalize the mutable fields of a Project create/update.
pub fn validate_project_draft(
    name: &str,
    description: Option<&str>,
    source: Option<&ProjectSource>,
    locations: &[ProjectLocationInput],
    session_defaults: Option<&ProjectSessionDefaults>,
    image_digest: Option<&str>,
) -> Result<NormalizedProject, ProjectValidationError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(ProjectValidationError::EmptyName);
    }
    if has_control_characters(name) {
        return Err(ProjectValidationError::NameHasControlCharacters);
    }
    if name.chars().count() > PROJECT_NAME_MAX_CHARS {
        return Err(ProjectValidationError::NameTooLong {
            max: PROJECT_NAME_MAX_CHARS,
        });
    }

    let description = trimmed_nonempty(description);
    if let Some(description) = &description {
        if has_forbidden_description_character(description) {
            return Err(ProjectValidationError::DescriptionHasControlCharacters);
        }
        if description.chars().count() > PROJECT_DESCRIPTION_MAX_CHARS {
            return Err(ProjectValidationError::DescriptionTooLong {
                max: PROJECT_DESCRIPTION_MAX_CHARS,
            });
        }
    }

    let source = match source {
        None => None,
        Some(source) => {
            let repository_url = source.repository_url.trim();
            if repository_url.is_empty() {
                return Err(ProjectValidationError::EmptyRepositoryUrl);
            }
            if repository_url.chars().count() > PROJECT_REPOSITORY_URL_MAX_CHARS {
                return Err(ProjectValidationError::RepositoryUrlTooLong {
                    max: PROJECT_REPOSITORY_URL_MAX_CHARS,
                });
            }
            if !is_valid_repository_url(repository_url) {
                return Err(ProjectValidationError::RepositoryUrlInvalid);
            }

            let reference = source.reference.trim();
            if reference.is_empty() {
                return Err(ProjectValidationError::EmptySourceRef);
            }
            if reference.chars().count() > PROJECT_REF_MAX_CHARS {
                return Err(ProjectValidationError::SourceRefTooLong {
                    max: PROJECT_REF_MAX_CHARS,
                });
            }
            if !is_valid_source_ref(reference) {
                return Err(ProjectValidationError::SourceRefInvalid);
            }

            Some(ProjectSource {
                repository_url: repository_url.to_string(),
                reference: reference.to_string(),
            })
        }
    };

    if locations.len() > PROJECT_LOCATION_LIMIT {
        return Err(ProjectValidationError::TooManyLocations {
            max: PROJECT_LOCATION_LIMIT,
        });
    }
    let mut normalized_locations: Vec<NormalizedProjectLocation> =
        Vec::with_capacity(locations.len());
    let mut default_count = 0usize;
    for (index, input) in locations.iter().enumerate() {
        let (location_id, loc_name, is_default, kind, checkout_policy) = match input {
            ProjectLocationInput::Legacy(legacy) => (
                None,
                None,
                false,
                LocationKind::Existing {
                    agent_id: legacy.agent_id.clone(),
                    path: legacy.path.clone(),
                },
                LocationCheckoutPolicy::default(),
            ),
            ProjectLocationInput::Unified(draft) => (
                draft.location_id.clone(),
                draft.name.clone(),
                draft.is_default,
                draft.kind.clone(),
                draft.checkout_policy.clone(),
            ),
        };
        let location_id = match trimmed_nonempty(location_id.as_deref()) {
            Some(id) => {
                if !is_valid_location_id(&id) {
                    return Err(ProjectValidationError::InvalidLocationId);
                }
                Some(id)
            }
            None => None,
        };
        let kind = validate_location_kind(index, &kind)?;
        let loc_name = normalize_location_name(loc_name.as_deref(), &kind)?;
        let checkout_policy = validate_checkout_policy(&checkout_policy)?;

        if is_default {
            default_count += 1;
            if default_count > 1 {
                return Err(ProjectValidationError::MultipleDefaultLocations);
            }
        }
        let duplicate = normalized_locations
            .iter()
            .any(|existing| match (&existing.kind, &kind) {
                (
                    LocationKind::Existing {
                        agent_id: a1,
                        path: p1,
                    },
                    LocationKind::Existing {
                        agent_id: a2,
                        path: p2,
                    },
                ) => a1 == a2 && p1 == p2,
                (
                    LocationKind::Managed {
                        agent_id: a1,
                        workspace_id: w1,
                        ..
                    },
                    LocationKind::Managed {
                        agent_id: a2,
                        workspace_id: w2,
                        ..
                    },
                ) => a1 == a2 && w1 == w2,
                _ => false,
            });
        if duplicate {
            return Err(ProjectValidationError::DuplicateLocation { index });
        }
        normalized_locations.push(NormalizedProjectLocation {
            location_id,
            name: loc_name,
            is_default,
            kind,
            checkout_policy,
        });
    }

    let session_defaults = match session_defaults {
        None => None,
        Some(defaults) => {
            let shell = normalize_default_ref("shell", defaults.shell.as_deref())?;
            let sandbox_policy_ref = normalize_default_ref(
                "sandbox_policy_ref",
                defaults.sandbox_policy_ref.as_deref(),
            )?;

            if defaults.env_profile_ids.len() > PROJECT_ENV_PROFILE_LIMIT {
                return Err(ProjectValidationError::TooManyEnvProfiles {
                    max: PROJECT_ENV_PROFILE_LIMIT,
                });
            }
            let mut profile_ids: Vec<String> = Vec::with_capacity(defaults.env_profile_ids.len());
            for (index, profile_id) in defaults.env_profile_ids.iter().enumerate() {
                let profile_id = profile_id.trim();
                if profile_id.is_empty() {
                    return Err(ProjectValidationError::EmptyEnvProfileId { index });
                }
                if has_control_characters(profile_id) || profile_id.chars().any(char::is_whitespace)
                {
                    return Err(ProjectValidationError::EnvProfileIdHasControlCharacters { index });
                }
                if profile_id.chars().count() > PROJECT_ENV_PROFILE_ID_MAX_CHARS {
                    return Err(ProjectValidationError::EnvProfileIdTooLong {
                        index,
                        max: PROJECT_ENV_PROFILE_ID_MAX_CHARS,
                    });
                }
                if profile_id.contains('/')
                    || profile_id.contains('\\')
                    || profile_id.contains("..")
                {
                    return Err(ProjectValidationError::EnvProfileIdInvalid { index });
                }
                if profile_ids.iter().any(|existing| existing == profile_id) {
                    return Err(ProjectValidationError::DuplicateEnvProfileId { index });
                }
                profile_ids.push(profile_id.to_string());
            }

            Some(ProjectSessionDefaults {
                shell,
                env_profile_ids: profile_ids,
                sandbox_policy_ref,
            })
        }
    };

    let image_digest = trimmed_nonempty(image_digest);
    if let Some(digest) = &image_digest {
        if !is_valid_image_digest(digest) {
            return Err(ProjectValidationError::InvalidImageDigest);
        }
    }

    Ok(NormalizedProject {
        name: name.to_string(),
        description,
        source,
        locations: normalized_locations,
        session_defaults,
        image_digest,
    })
}
