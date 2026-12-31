use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};

pub use super::events_v1::*;
use crate::contracts::agent::v1::ProbedAddress;
use crate::contracts::env::v1::{
    ActiveEnvFile, EnvFileRef, EnvSnapshot, SessionEnvBindingState, SessionEnvEffectiveObservation,
    SessionEnvProfile,
};
use crate::contracts::sandbox::v1::{
    SandboxCurrentContext, SandboxExecutionReport, SandboxImageSelection, SandboxPolicy,
    SandboxPolicyDraft,
};
use crate::RedactedToken;

/// The role one Managed image plays in the prepared composition.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ManagedImageRole {
    /// Mounted read-only at `/`.
    Base,
    /// The read-only Project Source image at `/workspace`.
    Workspace,
    /// A read-only toolchain image at `/opt/<name>`.
    Toolchain,
}

/// One OCI object reachable from a resolved Manifest (#3499).
///
/// The Server mints one of these per reachable descriptor; the Agent fetches
/// exactly this set. A route is authorization for that object only, not for an
/// arbitrary digest the caller happens to know.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedImageObjectGrant {
    /// `sha256:<64 lowercase hex>` of the exact object bytes.
    pub digest: String,
    /// The standard OCI media type of those bytes.
    pub media_type: String,
    /// Exact byte count, verified by both sides.
    pub size_bytes: u64,
    /// Authorized route. A Tag-reachable catalog object (#4250) carries a
    /// repository-scoped standard OCI route, `/v2/<repo>/blobs/<digest>` (a
    /// Manifest object uses `/v2/<repo>/manifests/<digest>`); an untagged build or
    /// digest-only legacy row keeps the bounded compatibility route
    /// `/images/blobs/<digest>`.
    pub path: String,
}

/// The distribution source class for an authorized image grant (#5845).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageDistributionSourceKind {
    /// The connected `nession-server` LAN `/v2/` Registry.
    ServerRegistry,
    /// An external standard OCI Distribution v2 Registry (e.g. GHCR).
    OciRegistry,
    /// Another authorized Agent's read-only `/v2/` Registry.
    PeerRegistry,
}

/// Authentication mode for one image distribution source (#5845).
/// Phase 1 supports only `server_token` (for `server_registry`) and
/// `anonymous` (for public/unauthenticated OCI registries).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageDistributionAuthMode {
    /// Authenticate with the Agent's own Server Token (`server_registry` only).
    ServerToken,
    /// Public / anonymous OCI Distribution v2 access (including 401 anonymous Bearer exchange).
    Anonymous,
}

/// One ordered, credential-free image distribution location (#5845).
///
/// This type deliberately carries NO token, password, credential reference, or
/// authorization header. `server_auth_token` may only ever be sent to a
/// `server_registry` source derived from the Agent's own `server_url`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageDistributionSource {
    pub kind: ImageDistributionSourceKind,
    /// Registry base URL (scheme + authority, no path/credentials).
    /// Absent for `server_registry` because the Agent derives its own Server origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// OCI repository path (lowercase `[a-z0-9._/-]+`).
    pub repository: String,
    pub auth_mode: ImageDistributionAuthMode,
    /// Advisory CDN redirect hosts associated with this source (still bounded
    /// by the Agent's own redirect allowlist).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redirect_hosts: Vec<String>,
}

/// One image the Agent must make ready in its authorized EROFS cache.
///
/// `path` is the Server's authorized route for this digest. The Agent derives
/// the absolute URL from its own configured Server address; the Server never
/// guesses its public hostname.
///
/// A Manifest-aware grant sets `digest`/`path` to the resolved Manifest and
/// fills `objects` with the Manifest, Config and EROFS (or Composite) descriptors
/// it is allowed to fetch. A Tag-reachable catalog Manifest (#4250) is served
/// through the standard OCI `/v2/<repo>/manifests/<digest>` route and its objects
/// through `/v2/<repo>/blobs/<digest>`; an untagged build or digest-only legacy
/// row keeps the bounded compatibility route `/images/blobs/<digest>`. A legacy
/// grant leaves `objects` empty and its `digest` is the raw EROFS blob identity.
///
/// `sources` (#5845) is an additive ordered list of verified distribution
/// locations for this pinned digest (`server_registry`, `oci_registry`,
/// `peer_registry`). When absent/empty, older Agents and legacy grants continue
/// to use `path` / `objects` against the connected Server.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedImageGrant {
    pub role: ManagedImageRole,
    /// `sha256:<64 lowercase hex>` of the exact bytes.
    pub digest: String,
    /// Authorized route. A Tag-reachable catalog Manifest (#4250) uses the
    /// standard OCI `/v2/<repo>/manifests/<digest>`; an untagged build or
    /// digest-only legacy row keeps the bounded compatibility route
    /// `/images/blobs/<digest>`.
    pub path: String,
    /// `/opt/<name>` for a toolchain image; absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Reachable OCI objects of a resolved Manifest; empty for a legacy
    /// digest-addressed EROFS grant.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<ManagedImageObjectGrant>,
    /// Ordered, credential-free distribution sources for this pinned digest (#5845).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<ImageDistributionSource>,
}

/// The Server→Agent Managed creation input.
///
/// The Agent downloads and verifies every image, resolves the composition
/// paths from its own cache namespace and creates the initial Pane in a
/// prepared SandboxExecution. A missing cache, grant or capability refuses the
/// create; there is no Native fallback.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedSessionImages {
    pub images: Vec<ManagedImageGrant>,
}

/// One read-only toolchain artifact requested for a Managed Session.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedToolchainRequest {
    /// `sha256:<64 lowercase hex>` of a ready Image Manager artifact.
    pub digest: String,
    /// Optional user/Session override for the actual mount target.
    ///
    /// When absent, the resolved Manifest's advisory
    /// `io.nession.mount.default` proposes the target; when neither exists the
    /// create fails closed. The Sandbox owns the final target rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

/// Client request for a Managed EROFS-backed Session (#3062).
///
/// The named Project supplies the read-only Project Source image
/// (`projects.image_digest`); this request names the Base Runtime and optional
/// toolchain artifacts. The Server pins every digest, authorizes each one and
/// hands the Agent scoped download grants; the Agent prepares its durable
/// cache and asks the Sandbox for the composition. There is no Native
/// fallback when any step fails.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientManagedCreate {
    /// The Base Runtime image mounted read-only at `/`.
    pub base_digest: String,
    /// Optional read-only toolchains mounted at `/opt/<name>`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub toolchains: Vec<ManagedToolchainRequest>,
}

// --- Server → Agent command payloads ---

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerSessionCreatePayload {
    /// Persist the final successful command receipt before acknowledgement.
    #[serde(default)]
    pub persist_receipt: bool,
    pub request_id: String,
    pub name: String,
    #[serde(default = "default_width")]
    pub width: u16,
    #[serde(default = "default_height")]
    pub height: u16,
    /// Initial working directory for the new session. Validated agent-side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    /// Resolved env-file snapshots to inject via `tmux new-session -e`.
    /// Empty (default) preserves the pre-env-feature behaviour exactly.
    #[serde(default)]
    pub env_snapshots: Vec<EnvSnapshot>,
    /// The ordered profile selection these snapshots materialize at create
    /// time (#170). Absent for a caller that only knows snapshots; the Agent
    /// then derives refs from the snapshots themselves.
    #[serde(default)]
    pub binding_profiles: Vec<SessionEnvProfile>,
    /// The Server's desired binding revision for this creation. Absent means
    /// the Agent starts a local revision at 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_revision: Option<u64>,
    /// The fixed column count this Session should be created at (#2487).
    ///
    /// In a central deployment the Server states its release-selected value;
    /// a standalone caller omits it and the Agent uses its own configuration.
    /// An existing Session is never resized by this field — it is a creation
    /// parameter only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_cols: Option<u16>,
    /// Optional, versioned Sandbox policy binding for this Session (#2681).
    ///
    /// Absent means the Session is created exactly as before: Native. The
    /// Agent validates and compiles the policy before it creates any host
    /// resource; an explicitly requested guarantee that the host cannot
    /// install refuses the create instead of falling back to Native.
    ///
    /// The Web projection omits the field deliberately: V1 has no Web surface
    /// for Sandbox configuration, and the policy's native cgroup keys
    /// (`memory.max`) cannot be generated under the Web naming rule. The Rust
    /// contract is the wire owner; `nession-sandbox` is the validator.
    #[cfg_attr(feature = "codegen", ts(skip))]
    #[cfg_attr(feature = "schema", schemars(skip))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<SandboxPolicy>,
    /// Managed EROFS creation input (#3062). The Agent prepares every image
    /// from its owned durable cache and creates the Pane in a prepared
    /// SandboxExecution; absence preserves the ordinary create path.
    #[cfg_attr(feature = "codegen", ts(skip))]
    #[cfg_attr(feature = "schema", schemars(skip))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed: Option<ManagedSessionImages>,
    /// Initial Session work context committed by this create (#4081).
    ///
    /// Absent preserves the pre-#4081 create exactly. When present, the Agent
    /// validates it before any Session side effect and commits it as the new
    /// incarnation's revision 1 before reporting success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_metadata: Option<SessionInitialMetadata>,
    /// Optional caller-declared parent association (#4729). The same field and
    /// semantics as [`SessionCreatePayload::parent`]: immutable creation
    /// context, Agent-owned persistence, never authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionRef>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerSessionKillPayload {
    pub request_id: String,
    pub name: String,
    /// Optional incarnation precondition for a destructive kill (#4302).
    ///
    /// Present: the Agent terminates the Session only while the public name
    /// still names exactly that durable tmux instance, so a caller that
    /// observed incarnation A can never kill a same-name replacement B.
    /// Absent: the legacy Web/CLI name-addressed kill is unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_instance_id: Option<String>,
}

pub(crate) fn default_width() -> u16 {
    80
}

pub(crate) fn default_height() -> u16 {
    24
}

// --- Agent → Server command response payload ---

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentCommandResponsePayload {
    pub request_id: String,
    pub command: String,
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    /// The sandbox mechanisms the Agent verified for a sandboxed create.
    /// Omitted from the Web projection for the same reason as the policy.
    #[cfg_attr(feature = "codegen", ts(skip))]
    #[cfg_attr(feature = "schema", schemars(skip))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<SandboxExecutionReport>,
    /// The durable tmux instance identity of the Session this create made
    /// (#4081). Present on success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// The initial work context committed with this create (#4081). Present
    /// only when the request supplied `initial_metadata`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<SessionMetadata>,
}

// --- Client → Server session command payloads ---

/// How a create resolves its environment selection against Project Session
/// defaults (#3649).
///
/// The field that carries this on [`ClientSessionCreatePayload`] is optional.
/// Absent preserves the legacy precedence: a non-empty `env_files` replaces,
/// an empty one inherits the named Project's defaults. `Inherit` asks for the
/// Project defaults explicitly and refuses a simultaneous explicit selection;
/// `Replace` uses `env_files` exactly, including an empty list that means
/// "No environment".
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvSelectionMode {
    /// Resolve the named Project's declared defaults at create time.
    Inherit,
    /// Use `env_files` as the complete replacement, even when it is empty.
    Replace,
}

/// Explicit creation intent supplied by external automation.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionCreateScope {
    /// Associate the new Session with a Nession Project resolved from
    /// `nession_server_project_list` / `nession_server_project_get`.
    Project {
        /// Server-minted Project identity (`project-<uuid>`).
        project_id: String,
    },
    /// Create an explicitly independent Session outside any Project.
    Standalone {
        /// Concise human-readable reason (no credentials) why this Session is independent.
        reason: String,
    },
}

use crate::contracts::project::v1::{
    LocationCheckoutMode, WorktreeCleanupPolicy, WorktreeOwnership,
};

/// Checkout mode recorded on a Session's workspace binding (#5787).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionCheckoutMode {
    #[default]
    Direct,
    Worktree,
}

impl From<LocationCheckoutMode> for SessionCheckoutMode {
    fn from(mode: LocationCheckoutMode) -> Self {
        match mode {
            LocationCheckoutMode::Direct => Self::Direct,
            LocationCheckoutMode::Worktree => Self::Worktree,
        }
    }
}

/// Checkout intent supplied when creating a Project-scoped Session (#5787).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionCheckoutIntent {
    /// Launch directly in the Location's root directory.
    Direct,
    /// Create a fresh Nession-managed Git worktree before starting the Session.
    NewWorktree {
        /// Git branch name to create or check out for the new worktree.
        branch: String,
        /// Optional base Git ref (branch, tag, or commit SHA) for the new worktree.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_ref: Option<String>,
        /// Optional short directory slug under the managed worktree root.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        slug: Option<String>,
        /// Cleanup policy applied when the Session bound to this worktree terminates.
        #[serde(default)]
        cleanup_policy: WorktreeCleanupPolicy,
    },
    /// Attach this Session (`1:N`) to an existing Git worktree matching `common_dir`.
    AttachWorktree {
        /// Absolute path to an existing Git worktree sharing the Location's repository.
        worktree_path: String,
    },
}

/// Worktree metadata recorded inside a [`SessionWorkspaceBinding`] (#5787).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionWorktreeBinding {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha: Option<String>,
    pub ownership: WorktreeOwnership,
    #[serde(default)]
    pub cleanup_policy: WorktreeCleanupPolicy,
}

/// Incarnation-fenced Session workspace binding (#5787).
///
/// Upgrades `session_project_bindings` so Nession remembers the exact
/// `location_id`, `checkout_mode`, and optional worktree. For `Managed`
/// Locations, `effective_working_dir` is ALWAYS `None` (host cache path stays
/// Agent-internal).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionWorkspaceBinding {
    pub project_id: String,
    pub location_id: String,
    pub checkout_mode: SessionCheckoutMode,
    /// Host path for `Existing` Locations; strictly `None` for `Managed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_working_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<SessionWorktreeBinding>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionCreatePayload {
    /// Stable caller-generated UUID for a scoped create and its retries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<SessionCreateScope>,
    pub agent_id: String,
    pub name: String,
    /// Absolute path on the target agent for the session's initial cwd.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    /// Env files to source into the session as it is created.
    ///
    /// The Server has always read this off the payload and the Web has always
    /// sent it. It was not declared, and moving the payload into the type is
    /// what surfaced that — a move is not something a `json!`-style read can
    /// hide, so the compiler pointed at the second read instead of a reviewer
    /// having to notice it.
    #[serde(default)]
    pub env_files: Vec<EnvFileRef>,
    /// Explicit create-time ENV intent (#3649).
    ///
    /// `inherit` resolves the Project's ordered Server ENV references and
    /// refuses an explicit `env_files` selection; `replace` uses `env_files`
    /// exactly, including an empty list that explicitly binds no environment.
    /// Absent keeps the legacy behavior: empty `env_files` with a Project
    /// inherits its defaults, while non-empty `env_files` overrides them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_selection_mode: Option<EnvSelectionMode>,
    /// Optional, versioned Sandbox policy binding for this Session (#2681).
    /// The Server routes it to the Agent, which is the validating owner.
    #[cfg_attr(feature = "codegen", ts(skip))]
    #[cfg_attr(feature = "schema", schemars(skip))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<SandboxPolicy>,
    /// Optional Project this Session is created from (#3025).
    ///
    /// When present, `agent_id` and `working_dir` must name one of the
    /// Project's Existing Locations. The Project is only a declaration: the
    /// Session owns its realized Environment Binding and runtime identity, so
    /// a later Project edit never mutates this Session. Absent preserves the
    /// pre-Project create path unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Request a Managed EROFS-backed Session (#3062, #3794). Requires
    /// `project_id` whose Project pins an image; the Server resolves and
    /// authorizes every artifact before handing the Agent preparation grants.
    ///
    /// The Web projection names immutable digests and optional `/opt/<name>`
    /// targets only. It never carries a host path, a download URL or a grant:
    /// the Server and Agent remain the executable owners.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed: Option<ClientManagedCreate>,
    /// Initial Session work context committed by this create (#4081).
    /// Absent preserves the pre-#4081 create exactly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_metadata: Option<SessionInitialMetadata>,
    /// Optional caller-declared parent association (#4729).
    ///
    /// The same optional, typed reference the direct Agent create carries. The
    /// Server validates its shape and — when its registry holds the named
    /// incarnation — refuses a known mismatch before any Session side effect;
    /// the Agent remains the writer. This is declared context, not authority,
    /// and it grants no access to the parent Session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionRef>,
    /// Optional unified Project Location (`loc-<uuid>`) to bind (#5787).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_id: Option<String>,
    /// Optional checkout intent (`direct | new_worktree | attach_worktree`) (#5787).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<SessionCheckoutIntent>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionKillPayload {
    pub session_id: String,
    /// Optional incarnation precondition for a destructive kill (#4302).
    ///
    /// Present: the Server forwards it to the Agent, which refuses a kill
    /// aimed at a same-name replacement of the instance the caller observed.
    /// Absent: the legacy Web/CLI name-addressed kill is unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_instance_id: Option<String>,
}

// --- Server → Client session command response payloads ---

/// Machine-readable corrections for Project context resolution at creation.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionCreateContextError {
    #[serde(rename = "PROJECT_CONTEXT_REQUIRED")]
    ProjectContextRequired,
    #[serde(rename = "PROJECT_CONTEXT_CONFLICT")]
    ProjectContextConflict,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionCreateResponsePayload {
    /// Declared Projects eligible for a corrected create on this Agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidate_project_ids: Vec<String>,
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Optional structured correction accompanying a Project-context refusal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_error: Option<SessionCreateContextError>,
    /// Non-fatal warnings from resolving/materializing the initial Environment
    /// Binding (reserved-key collisions, parse warnings). Empty on refusal.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// The Project membership committed with this Session create (#3082).
    ///
    /// Present only when the create named a Project whose Existing Location was
    /// validated. The Agent never sees this field; the Server owns the link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// The sandbox mechanisms verified in effect, for a sandboxed create.
    #[cfg_attr(feature = "codegen", ts(skip))]
    #[cfg_attr(feature = "schema", schemars(skip))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<SandboxExecutionReport>,
    /// The durable tmux instance identity of the Session this create made
    /// (#4081). Present on success; use it as `expected_instance_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// The initial work context committed with this create (#4081). Present
    /// only when the request supplied `initial_metadata`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<SessionMetadata>,
    /// The parent association committed with this create (#4729). The Server
    /// returns it only when the Agent confirmed the same value; a requested
    /// parent omitted here is an explicit partial failure, not success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionRef>,
    /// The resolved unified Project Location (`loc-<uuid>`) bound by this create (#5787).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_id: Option<String>,
    /// The committed incarnation-fenced workspace binding (#5787).
    /// For `Managed` Locations, `effective_working_dir` is always `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_binding: Option<SessionWorkspaceBinding>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionKillResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The actionable classification of a refusal (#4302); see
    /// [`WebSessionKillResponse::error_kind`], the same wire's Server-side
    /// declaration. Absent on success and on legacy name-only refusals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

// --- Client ↔ Server session attach ---

/// `server.session.attach` — request to attach to a session.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionAttachPayload {
    pub session_id: String,
    /// "auto" | "p2p" | "relay". The client resolves "auto" itself by first
    /// asking for "p2p" and falling back to "relay", so the server only ever
    /// sees "p2p" or "relay" in practice.
    #[serde(default = "default_attach_mode")]
    pub preferred_mode: String,
    /// Resolved env-file snapshots for attach-time injection (relay mode).
    /// Empty (default) preserves the pre-env-feature behaviour.
    #[serde(default)]
    pub env_snapshots: Vec<EnvSnapshot>,
    /// When set, the server connects to this exact URL for relay mode instead
    /// of auto-selecting from the agent's advertised addresses.  The URL must
    /// be one of the addresses returned in the attach response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
}

pub(crate) fn default_attach_mode() -> String {
    "p2p".to_string()
}

/// `server.session.attach`'s reply: how to reach the session, or the refusal.
///
/// Untagged for the same reason its two siblings are — the arms are **disjoint**.
/// A success always carries `mode` and never `message`; a refusal carries
/// `message` and never `mode`. `status` is on both, so it is not what
/// discriminates; the required `mode` against the required `message` is.
///
/// **This was one flat struct until #1015, and that is why it described neither
/// arm.** It required `mode`, which a refusal does not send, so a
/// contract-abiding client could not decode a failed attach *at all* — the
/// error was `missing field 'mode'`, which is a decoder complaining about a
/// shape the Server has never produced. And it declared an `error` field that
/// no arm has ever sent: the refusal has always said `message`.
///
/// Found by pointing a typed consumer at the wire, which is the argument for
/// having one. The handler was never wrong and does not change here; only the
/// description of it does.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ClientSessionAttachReply {
    Attached(ClientSessionAttachResponsePayload),
    Refused(SessionRefusal),
}

/// The success arm of [`ClientSessionAttachReply`].
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionAttachResponsePayload {
    /// Always `"success"`. The refusal arm carries `"error"` under the same
    /// name, which is why this is not an enum — see [`SessionRefusal::status`].
    pub status: String,
    /// `"p2p"` or `"relay"`.
    pub mode: String,
    /// The session this reply describes, echoed back. Both arms send it, and
    /// the browser's session runtime gates on it — but it was missing from this
    /// type, so a consumer reading the contract could not know it was there.
    #[serde(default)]
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    /// Legacy single endpoint (first/preferred address). Kept so old clients
    /// that only read `agent_address` keep working.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_address: Option<String>,
    /// Full list of candidate endpoints with probe status, priority order.
    /// Clients test latency across these and fall back address-by-address.
    #[serde(default)]
    pub addresses: Vec<ProbedAddress>,
    /// The resolved target Agent's durable inbound token (#3440).
    ///
    /// Present when `mode` is `"p2p"`; absent for `"relay"`, where the Server
    /// dials the Agent itself and the browser never holds the token.
    ///
    /// The Server hands this to an authenticated client only after resolving
    /// this reply's Session and Agent, and returns the token cached from that
    /// Agent's authoritative registration generation. It is not a per-attach
    /// grant: the Agent's own verifier accepts it for as long as it remains the
    /// Agent's current token, so reconnects need no reissue. Sending it to a
    /// client also grants that client the Agent's whole trusted surface — the
    /// explicit 0.x tradeoff in #3440, not a per-Session scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "codegen", ts(type = "string"))]
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub agent_token: Option<RedactedToken>,
    /// The Server's release-selected fixed column count (#2487).
    ///
    /// The browser renders this width when its embedded build value differs,
    /// so a mixed release cannot draw a grid the Server does not agree with.
    /// An existing Session's authoritative width is stated by the Agent on
    /// attach and takes precedence over this value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_cols: Option<u16>,
    /// The Web maximum CSS font size this Server was released with, mirrored
    /// for introspection (#2487). Not a PTY parameter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_web_font_size: Option<f64>,
    /// Safe auth-only P2P preparation as advertised by the registered Agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p2p_preparation_safe: Option<bool>,
}

// --- Env application to sessions ---

/// `server.session.env.apply` — apply env files to an already-running session
/// via `tmux set-environment` (attach-time).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionEnvApplyPayload {
    pub session_id: String,
    pub env_files: Vec<EnvFileRef>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionEnvUnsetPayload {
    pub session_id: String,
    /// The specific files (by name) previously applied by this client that
    /// should now be removed via `tmux set-environment -u`.
    pub env_files: Vec<EnvFileRef>,
}

/// `agent.session.list`'s request: empty, and explicitly so.
///
/// The arm reads nothing off the payload — the Server asks and the agent
/// answers from its own tmux. `request: None` would say "this unit has no
/// request", which is false; it has one and it is empty. #920's edge cases call
/// this out directly: represent an empty request, do not conflate "empty" with
/// "no shape".
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentSessionListPayload {}

/// Server-only readback of one previously dispatched creation command.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionCreateReceiptQuery {
    pub request_id: String,
    pub command_id: String,
    pub name: String,
    pub instance_id: String,
}

/// `server.session.env.active` — request and reply.
///
/// The reply is **one shape with an optional error**, not two disjoint halves:
/// the refusal branches carry an empty list as well. So this needs no union,
/// unlike `ServerSessionListReply`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionEnvActivePayload {
    pub session_id: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionEnvActiveResponse {
    pub active: Vec<ActiveEnvFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `server.session.env.query` — request and reply.
///
/// Same shape as [`SessionEnvActiveResponse`]: one object with an optional
/// error, not two disjoint halves.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionEnvQueryPayload {
    pub session_id: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionEnvQueryResponse {
    /// **Names**, not references — the handler maps the agent's array through
    /// `as_str`, so this wire carries `["staging.env", …]` and not
    /// `[{ name, source, agent_id }]`. Written as `Vec<EnvFileRef>` first,
    /// which is what the field looks like it should be; reading the branch is
    /// what said otherwise.
    pub sourced_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionEnvResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

// --- Session Environment Binding (#170) ---

/// `server.session.env.binding.get` — read a Session's binding state.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionEnvBindingGetPayload {
    pub session_id: String,
}

/// `server.session.env.binding.set` — replace a Session's whole binding.
///
/// This is the canonical mutation. Order is the profile order, and the set is
/// the complete desired selection: an empty list clears the binding. There is
/// deliberately no per-file apply/unset in this unit — a caller never
/// constructs correctness from overlapping incremental operations.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionEnvBindingSetPayload {
    pub session_id: String,
    #[serde(default)]
    pub profiles: Vec<EnvFileRef>,
    /// The desired revision the caller read before this replacement.
    ///
    /// When present, the Server performs a durable compare-and-swap: a stored
    /// revision that no longer matches yields a `revision_conflict` refusal
    /// before any durable or Agent-side mutation, and the caller re-reads the
    /// binding rather than overwriting a concurrent writer. Absent for the
    /// legacy `apply`/`unset` adapters and for callers that predate the field;
    /// there is deliberately no `force`/`ignore_conflict` bypass.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
}

/// `server.session.env.binding.reapply` — re-resolve the currently desired
/// profiles and materialize a new binding revision.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionEnvBindingReapplyPayload {
    pub session_id: String,
    /// The desired revision the caller read before this reapply. Same
    /// compare-and-swap contract as
    /// [`ClientSessionEnvBindingSetPayload::expected_revision`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
}

/// `server.session.env.effective.get` — read the environment the Agent has
/// actually applied to this Session.
///
/// The question is addressed to the canonical Session identity; the browser's
/// Agent hint is not an authority. Only the binding-managed keys are eligible,
/// and `include_values` asks for allowlisted display values rather than
/// permitting them.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionEnvEffectiveGetPayload {
    pub session_id: String,
    /// Ask for values of keys the Agent explicitly allowlists. Defaults to
    /// false; the default answer is key names and redaction markers only.
    #[serde(default)]
    pub include_values: bool,
}

/// The answer to `server.session.env.effective.get`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionEnvEffectiveResponsePayload {
    /// Echoes the canonical Session identity the answer belongs to, so a
    /// client can fence a late reply against a Session switch.
    pub session_id: String,
    /// Whether an observation could be produced. A false answer names the
    /// reason in `error` and carries no effective state.
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective: Option<SessionEnvEffectiveObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Why a version-aware binding mutation was refused before any durable change.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionEnvBindingRefusalKind {
    /// `expected_revision` did not match the durable desired revision.
    RevisionConflict,
}

/// The reply shared by the three binding units above.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionEnvBindingResponsePayload {
    /// Whether the operation completed; a refused materialization can still
    /// advance the desired revision.
    pub success: bool,
    /// The state after the operation. Present on success and on a failed
    /// materialization, because the desired binding is still the truth the
    /// caller needs to see.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<SessionEnvBindingState>,
    /// Non-fatal warnings from resolving or materializing the profiles.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Why the operation failed, when it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// A machine-readable classification for a refusal that happened *before*
    /// any durable mutation. `None` means the ordinary `error` path: a refused
    /// materialization may still have advanced the desired revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<SessionEnvBindingRefusalKind>,
}

// ============================================================================
// Terminal resize events
// ============================================================================

/// Agent → Server: tmux session resized.
/// Agent parses tmux control mode `%window-resize` events and sends this
/// payload with the session id and new dimensions.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentTerminalResizePayload {
    pub session_id: String,
    pub cols: u16,
    pub rows: u16,
}

/// Server → Client: broadcast terminal resize to all attached clients.
/// Reuses the message type name already used by CLI (`terminal.resize`).
/// The `session_id` lets each client route to its per-session callback —
/// clients may be attached to multiple sessions on the same WebSocket.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerTerminalResizePayload {
    pub session_id: String,
    pub cols: u16,
    pub rows: u16,
}

// ============================================================================
// One-way agent → server reports
// ============================================================================

/// `server.agent.git-invalidated` — the retired Agent Git invalidation report
/// (#1008, retired by #4455).
///
/// Current Agents never send it: package A removed the repository watcher, the
/// Agent outbox lane and the Web `agent.git.invalidated` push. The Server keeps
/// the route and this shape for one compatibility window so an Agent binary
/// from before the change can still deliver its authenticated frame; the
/// handler consumes it and answers nothing, with no fanout. Remove the route,
/// handler, catalog entry and this shape once the supported Agent matrix can
/// no longer contain a producer.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentGitInvalidatedPayload {
    pub agent_id: String,
    /// Bare tmux session name — the same spelling git operations use.
    pub session: String,
    /// Monotonic per (agent, session) invalidation epoch from the provider.
    pub epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `server.agent.session-update` — the agent reports one tmux session's state.
///
/// One-way: the server applies it and answers **nothing on every branch**.
/// `handle_agent_session_update` has five exits and all five are
/// `Reply(None)` — two of them deliberate early-outs (unregistered agent,
/// unknown status), which is why "answers nothing" is not the same claim as
/// "always succeeds". Nothing answers it anywhere: under one wire per
/// operation a reply would arrive as `server.agent.session-update` itself, and
/// no such message is ever sent.
///
/// Hoisted out of `nession-agent`'s `server_client.rs`, which declared it
/// privately beside the code that sends it. That is the drift the protocol
/// module's own doc warns about for `Message<P>` — *"two definitions of a
/// framing contract are two answers"* — and it is invisible for exactly as long
/// as the two agree.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSessionUpdatePayload {
    pub agent_id: String,
    pub session_name: String,
    /// One of `active`, `detached`, `recovering`, `orphaned`, `zombie`, `gone`.
    ///
    /// A `String` and not an enum, deliberately: the server matches these and
    /// *warns and returns* on anything else, so a closed enum here would
    /// describe a validation the server does not perform. The values are named
    /// so a reader does not have to go and find them.
    pub status: String,
    pub window_count: u32,
    pub attached_clients: u32,
    /// Foreground command of the session's active pane, when tmux reports one.
    ///
    /// `Option` on the wire as well as in the type: the server folds an empty
    /// string to `None` before storing it, so `""` and *absent* already mean the
    /// same thing downstream. The contract says so rather than leaving a caller
    /// to discover it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_command: Option<String>,
    /// Durable tmux Session instance identity. See `SessionInfo::instance_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// Verified tmux server instance hosting this Session (#4601). Opaque
    /// `srv_…` id; absent from an Agent that predates scoped inventory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_instance_id: Option<String>,
    /// Native tmux session id (`$N`) scoped to `server_instance_id` (#4601).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_session_id: Option<String>,
    /// The explicit parent association of the reported incarnation (#4729).
    ///
    /// Absent is not affirmative knowledge of "no parent" for a legacy Agent;
    /// the Server preserves a known association for the same incarnation and
    /// never carries one across a replacement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionRef>,
}

// ============================================================================
// The command/request_id protocol
// ============================================================================

/// One Session Activity level observed by the Agent that owns the Session.
///
/// A **fourth, independent** Session dimension (#3804): `state` is
/// `working | idle | unknown` and never a reinterpretation of `status`,
/// Agent connectivity or attachment. `attention` is orthogonal to it.
///
/// This is the Server/Web projection of the Agent-owned coordinator snapshot;
/// the Agent remains the only authority that produced it.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionActivityView {
    /// `working`, `idle` or `unknown`.
    ///
    /// A `String` rather than an enum, matching `status`'s treatment on the
    /// adjacent payload: the Server validates the value and refuses anything
    /// else, so a closed enum here would describe validation that lives
    /// elsewhere.
    pub state: String,
    /// `input_required` when the owning capability needs the user, else absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<String>,
    /// The capability that owns the Pane whose level produced this aggregate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_id: Option<String>,
    /// When the Agent observed this level (Unix milliseconds).
    pub observed_at_ms: i64,
}

/// `server.agent.session-activity` — one Activity level from an Agent.
///
/// One-way, like `server.agent.session-update`, but deliberately a separate
/// unit: an Activity change is **not** Session interaction recency, so it must
/// not travel through the update handler that stamps `last_activity`.
///
/// The Agent sends it only when the level changes (or on full resync). The
/// Server keeps it in memory, fences it by incarnation/epoch/generation, and
/// projects it into `WebSessionInfo::activity`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSessionActivityPayload {
    pub agent_id: String,
    pub session_name: String,
    /// Durable tmux Session incarnation. A level for another incarnation is
    /// refused; a same-name recreation never inherits Activity.
    pub instance_id: String,
    /// Verified tmux server instance hosting the Session (#4601). Absent for a
    /// primary-only Agent; an Activity report for another server scope is
    /// refused by the Server once scoped inventory is enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_instance_id: Option<String>,
    /// Agent-process epoch. A restarted Agent has a new epoch and its
    /// generation counter may restart at 1 without being read as stale.
    pub epoch: String,
    /// Monotonic per `(epoch, Session)`; non-increasing values are refused.
    pub generation: u64,
    /// `working`, `idle` or `unknown`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_id: Option<String>,
    /// When the Agent observed this level (Unix milliseconds).
    pub observed_at_ms: i64,
}

/// `agent.session.report` — the Server asks an Agent to report its sessions.
///
/// Request-only, **because its answer is a different unit**. The agent replies
/// on `server.agent.command-response`, carrying
/// `{request_id, command, success, sessions}` — that is the entire point of the
/// `command`/`request_id` protocol, and it is why `server.agent.command-response`
/// is a unit of its own with a request and no response. Declaring a reply here
/// would describe a message nobody sends.
///
/// `request_id` is injected by `agent_command_with_timeout` at the Server, not
/// by the caller — it is the correlation key the broker matches the answer on,
/// and the arm reaches for it before it does anything else.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerSessionReportPayload {
    pub request_id: String,
}

/// `server.session.relay.begin` — Phase 2 of relay attach.
///
/// Phase 1 (`server.session.attach`, relay mode) returned the candidate
/// addresses but did **not** enter relay forwarding. The browser sends this once
/// the Terminal is mounted and subscribed, and only then does data flow.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientRelayBeginPayload {
    /// `"<agent_id>:<session_name>"` — the same composite the rest of the tree
    /// uses, split by the handler with `split_once(':')`.
    pub session_id: String,
    /// Manual relay URL override. When present the server uses exactly this URL
    /// instead of ranking the agent's advertised addresses.
    ///
    /// Carries the ranking's *input*, not its output: the field is read before
    /// any address is examined, so on a manual override the address list is
    /// never touched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    /// Terminal dimensions from the browser's `ResizeObserver`.
    ///
    /// `serde(default)` here is a **deserializer** tolerance, not an optional
    /// field, and the difference is visible: a sender that omits them gets the
    /// 80×24 fallback, but both stay plain `u16`s, so the generated TypeScript
    /// requires them. The tolerance exists because the browser can mount the
    /// Terminal before it has measured anything and that has never been an
    /// error — not as a licence to leave the size unstated.
    ///
    /// Worth spelling out because the two readings differ and only one of them
    /// is what a caller sees: a reader who took "defaults rather than being
    /// required" at face value would find `cols: number` in the `.ts` and have
    /// to work out which was lying.
    #[serde(default = "default_cols")]
    pub cols: u16,
    #[serde(default = "default_rows")]
    pub rows: u16,
    /// Whether the browser's Terminal already holds this session's history, so
    /// the agent can be told whether to open the relay with a bootstrap (#321).
    ///
    /// The same question `ClientAttachPayload::needs_bootstrap` asks on the P2P
    /// path, answered by the same client and consumed by the same agent rule —
    /// it is only carried differently because on this path the Server, not the
    /// browser, is what sends the agent the attach. `None` (and a client that
    /// predates the field, which serialises nothing) means "decide it
    /// yourself", preserving the old behaviour exactly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_bootstrap: Option<bool>,
    /// Whether `cols`/`rows` are the browser's **measured** viewport, or the
    /// 80×24 placeholder its own default put there (#1265).
    ///
    /// The tolerance above is real — the Terminal can mount before it has
    /// measured anything — but the fallback it produces is not harmless. The
    /// attach resizes the **shared** window, and an application drawing inline
    /// rather than on the alternate screen repaints its screen into the
    /// scrollback on every real size change, so a fresh page costs two of them
    /// (to 80×24, and back when the browser's first measurement arrives) and
    /// leaves the application's screen duplicated in the history the user
    /// scrolls through.
    ///
    /// **Absence preserves the old meaning.** `None` and `Some(true)` both mean
    /// "these columns are the browser's own", which is what a client written
    /// before this field gets; `Some(false)` says the browser has not measured,
    /// and the Server forwards that to the agent, which inherits the pane's
    /// current size instead of forcing one nobody chose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_known: Option<bool>,
    /// The browser page's subscription identity, forwarded to the Agent
    /// attach this relay performs.
    ///
    /// The relay is one subscription: the Server opens its own Agent
    /// connection per relay, so two same-origin tabs are two relays with the
    /// same browser `client_id`. The id lets each tab recognise itself in
    /// `agent.terminal.control.changed`. Absence of this field is the same
    /// legacy identity rule as [`ClientAttachPayload::subscription_id`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// Keep the Server connection available for a scoped end receipt if this begin never reaches the Agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm_retirement: Option<bool>,
}

fn default_cols() -> u16 {
    80
}

fn default_rows() -> u16 {
    24
}

/// `server.session.relay.end` — stop the relay without closing the WebSocket.
///
/// The relay forwarding loop owns this operation while a relay is live. A
/// scoped request names the original begin and receives the same binding back
/// only after the Agent confirms retirement. A legacy request is one-way.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientRelayEndPayload {
    pub session_id: String,
    // A scoped request can be acknowledged only after the original Agent
    // subscription has retired. Legacy requests omit this and remain one-way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_request_id: Option<String>,
}

// --- The peer-to-peer projection (#678) ---
//
// The same operations a browser asks a *server* for, spoken directly to an
// agent. One unit, several wires: `session.create` is served by the server for
// a browser and by the agent for one, and this is the agent's second
// projection of it.

/// One Session **incarnation**: a canonical address plus its durable identity.
///
/// `session_id` is the address the tree already uses for a Session —
/// `<agent_id>:<session_name>` today, or the scoped route id #4601's codec
/// carries — and `instance_id` is that Session's durable
/// `@nession_instance_id`. The pair is deliberately not a name: a name is
/// recyclable, and a name-only reference would silently bind to whichever
/// incarnation holds the name now.
///
/// This shape is the creation-time **parent** association: a caller-declared
/// context link, never authenticated provenance or authority. It grants no
/// permission, is written only by the owning Agent, and is never derived from
/// a lookup.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRef {
    /// The canonical Session address.
    pub session_id: String,
    /// The durable tmux Session incarnation (`@nession_instance_id`).
    pub instance_id: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionInfo {
    pub name: String,
    pub created_at: u64,
    pub window_count: u32,
    pub attached_clients: u32,
    pub width: u16,
    pub height: u16,
    /// Foreground command of the session's active pane (`#{pane_current_command}`).
    ///
    /// Runtime observation, not durable session metadata: it changes as the user
    /// runs things, and it is absent when tmux reports nothing.
    pub foreground_command: Option<String>,
    /// Live cwd of the session's active pane when the agent last reported it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    /// Durable tmux Session instance identity (`@nession_instance_id`).
    ///
    /// A recyclable `agent_id:session_name` is not an incarnation: this id is
    /// created with the tmux Session, survives Agent restarts and is replaced
    /// when the name is killed and recreated. Project membership (#3082) and
    /// Session metadata (#2789) key on it. Absent only for a legacy Session
    /// that has not been asked yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// Bounded work-context summary (#4007).
    ///
    /// `available` is the Agent's answer at list time (revision 0 = confirmed
    /// empty); `unavailable` means the Agent could not read the metadata.
    /// Omitted by a legacy Agent that does not report summaries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<SessionMetadataAvailability>,
    /// Verified tmux server instance hosting this Session (#4601).
    ///
    /// Absent for a legacy Agent that does not report scoped identity and for
    /// the primary-only inventory this release produces. When present it is an
    /// opaque `srv_…` id, not a socket path or PID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_instance_id: Option<String>,
    /// Native tmux session id (`$N`) scoped to `server_instance_id` (#4601).
    ///
    /// The display `name` is a label, not identity: two servers can hold the
    /// same name and overlapping native ids. Absent when the Agent has not
    /// observed the native id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_session_id: Option<String>,
    /// The explicit parent association committed with this incarnation
    /// (#4729). Absent when the create declared no parent.
    ///
    /// The Agent is the only writer. A same-name replacement reports its own
    /// association — never the prior incarnation's — because the record lives
    /// with the tmux Session's `@nession_parent_*` options.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionRef>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionCreatePayload {
    pub name: String,
    #[serde(default = "default_width")]
    pub width: u16,
    #[serde(default = "default_height")]
    pub height: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    /// Resolved env-file snapshots to inject via `tmux new-session -e`.
    ///
    /// `ServerSessionCreatePayload` has carried this since the env feature
    /// landed; this projection did not, and the omission is what stopped the
    /// two being one protocol. `agent.session.create` is answered by the agent
    /// whichever side asks, so the two payloads have to be the same payload —
    /// and the difference was never a decision, just a field the direct path
    /// never grew.
    ///
    /// Empty (default) preserves the previous behaviour exactly for a caller
    /// that does not send it.
    #[serde(default)]
    pub env_snapshots: Vec<EnvSnapshot>,
    /// The ordered profile selection these snapshots materialize at create
    /// time (#170). The same field the Server states on its own create
    /// projection, so a direct and a relayed create are one binding model.
    #[serde(default)]
    pub binding_profiles: Vec<SessionEnvProfile>,
    /// The caller's desired binding revision. Absent means the Agent starts a
    /// local revision at 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_revision: Option<u64>,
    /// The fixed column count this Session should be created at (#2487).
    ///
    /// The Server's relayed create states its value; a direct caller omits it
    /// and the Agent uses its own configuration. Creation only: an existing
    /// Session keeps its pane's width.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_cols: Option<u16>,
    /// Optional, versioned Sandbox policy binding for this Session (#2681).
    /// The direct path and the relayed path carry the same policy type.
    #[cfg_attr(feature = "codegen", ts(skip))]
    #[cfg_attr(feature = "schema", schemars(skip))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<SandboxPolicy>,
    /// Managed EROFS creation input (#3062). Same payload on the Server-relayed
    /// and direct Agent projections.
    #[cfg_attr(feature = "codegen", ts(skip))]
    #[cfg_attr(feature = "schema", schemars(skip))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed: Option<ManagedSessionImages>,
    /// Initial Session work context committed by this create (#4081).
    ///
    /// Same field on the direct and Server-relayed projections, so every
    /// hosting route reaches the Agent with one create payload. Absent
    /// preserves the pre-#4081 create exactly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_metadata: Option<SessionInitialMetadata>,
    /// Optional caller-declared parent association (#4729).
    ///
    /// This is creation-time context, not metadata: it is immutable for the
    /// incarnation, never authorized or rewritten from a name lookup, and
    /// grants no permission. Absent means an independent Session. A peer that
    /// cannot persist a supplied value refuses or reports an explicit partial
    /// outcome; it never drops it silently.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionRef>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionKillPayload {
    pub name: String,
    /// Optional incarnation precondition for a destructive kill (#4302).
    ///
    /// Present: the Agent checks it against the name's current durable tmux
    /// instance inside the same keyed mutation lane as the termination, and
    /// refuses a stale caller as a `conflict` without touching the successor.
    /// Absent: the legacy name-addressed kill is unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_instance_id: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientAttachPayload {
    pub session_name: String,
    #[serde(default = "default_width")]
    pub width: u16,
    #[serde(default = "default_height")]
    pub height: u16,
    /// Whether `width`/`height` are this client's **measured** viewport, or the
    /// placeholder it had to send because it has not laid one out yet.
    ///
    /// A client that has not measured cannot say "no size" — the wire needs
    /// numbers — so it sends the defaults, and the agent must not read that as
    /// an instruction to make the session 80×24. The resize is not private to
    /// the client that asked for it: it moves the **shared** window, and an
    /// application that draws inline rather than on the alternate screen
    /// repaints its whole screen into the scrollback on every real size change.
    /// So a fresh page attaching with the placeholder costs two of those —
    /// one to the placeholder, one back when the client's first measurement
    /// arrives — and leaves the application's screen duplicated in the history
    /// the user scrolls through (#1265).
    ///
    /// **Absence preserves the old meaning.** `None` means "resize to
    /// `width`/`height`", which is what a client written before this field
    /// gets. `Some(false)` means the client has not measured: the agent
    /// inherits the pane's current size instead, making the attach a no-op for
    /// the geometry and the client's first real measurement the only resize.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_known: Option<bool>,
    /// Resolved env-file snapshots to apply via `tmux set-environment`
    /// before PTY creation. Empty (default) preserves pre-env behaviour.
    #[serde(default)]
    pub env_snapshots: Vec<EnvSnapshot>,
    /// Whether this client wants the session's history sent before live output
    /// (#321), or `None` for the agent's own answer.
    ///
    /// The agent cannot decide this alone. It knows whether the *backend* is
    /// already attached; it cannot know whether the client is holding a buffer
    /// with that history already in it — a page that reattached over a surviving
    /// socket keeps its xterm, and one whose xterm was rebuilt does not. The
    /// client is the only party that knows, so it says.
    ///
    /// **Absence preserves the old meaning.** `None` means "decide it yourself",
    /// which is the agent's rule: bootstrap a backend that is not attached yet,
    /// stay silent for one that is. That is also exactly what a client written
    /// before this field would get.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs_bootstrap: Option<bool>,
    /// The subscription this attach represents, distinct from the browser.
    ///
    /// The stable `client_id` is per **browser**, kept in localStorage, so
    /// every same-origin tab presents the same one. A subscription is one
    /// page's attach: two tabs must subscribe independently and receive the
    /// same broadcast, while a reconnect of one page must replace its own
    /// subscription rather than either tab's sibling.
    ///
    /// The client mints this per page instance and keeps it for that page's
    /// reconnects. **Absence preserves the v1 meaning**: the stable client id
    /// is the subscription identity, and a newer attach of that client
    /// replaces the older one — the behaviour a client written before this
    /// field already gets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

impl ClientAttachPayload {
    /// Whether this payload's `width`/`height` may be acted on.
    ///
    /// The resolution lives beside the field that defines it, so "absence
    /// preserves the old meaning" cannot be spelled differently at each attach
    /// arm — and so a reader asking "what does a missing size mean" has one
    /// place to land.
    pub fn size_is_authoritative(&self) -> bool {
        self.size_known.unwrap_or(true)
    }
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientDetachPayload {
    pub session_name: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionCapturePreviewPayload {
    pub session_name: String,
    pub lines: u32,
}

/// The client's request to `server.session.capture-preview`.
///
/// Distinct from [`SessionCapturePreviewPayload`] on purpose: that one is what
/// the *Server* sends the agent, and it names a `session_name`. The client sends
/// a `session_id` and may omit `lines`. The two halves of one protocol had
/// collided on a plausible name, which is why this is not called `…Payload`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionCapturePreviewPayload {
    pub session_id: String,
    /// How much scrollback to capture. Absent means 2000 — the value the
    /// handler has always defaulted to.
    #[serde(default = "default_preview_lines")]
    pub lines: u32,
}

pub(crate) fn default_preview_lines() -> u32 {
    2000
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionCapturePreviewResponse {
    pub ansi_b64: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cols: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<u16>,
}

// ── Agent-owned terminal capture and input (#4860) ─────────────────────────
//
// These are the provider-neutral capabilities behind the MCP Tools
// `nession_agent_session_capture` and `nession_agent_session_input`. The Agent
// is the semantic owner: it resolves the active pane on its private tmux
// server, fences the durable Session incarnation, captures through the tmux
// SDK, and writes input through the existing Session runtime and ControlLease.
// The Server only authorizes and relays; a standalone host only forwards the
// caller's explicit target.

/// The most history rows one capture may request (#4860).
pub const SESSION_CAPTURE_MAX_HISTORY_LINES: u32 = 2000;
/// The most UTF-8 bytes the text half of one capture may carry.
pub const SESSION_CAPTURE_MAX_TEXT_BYTES: usize = 256 * 1024;
/// The most pixels the image half may allocate before rendering is refused.
pub const SESSION_CAPTURE_MAX_IMAGE_PIXELS: u64 = 4_000_000;
/// The most bytes the encoded PNG may occupy.
pub const SESSION_CAPTURE_MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;
/// The most actions one input batch may carry.
pub const SESSION_INPUT_MAX_ACTIONS: usize = 64;
/// The most encoded bytes one input batch may occupy.
pub const SESSION_INPUT_MAX_BYTES: usize = 16 * 1024;

/// Validate one capture request against its own bounds.
///
/// Shared by the MCP Tool (which refuses before dispatch) and the Agent owner
/// (which refuses before touching tmux), so the two cannot drift.
pub fn validate_session_capture_request(
    mode: SessionCaptureMode,
    history_lines: u32,
) -> Result<(), String> {
    if history_lines > SESSION_CAPTURE_MAX_HISTORY_LINES {
        return Err(format!(
            "history_lines {history_lines} exceeds the {SESSION_CAPTURE_MAX_HISTORY_LINES}-line limit"
        ));
    }
    if mode == SessionCaptureMode::Image && history_lines > 0 {
        return Err(
            "history_lines must be 0 in image-only mode; image mode renders the visible screen"
                .to_string(),
        );
    }
    Ok(())
}

/// Validate one ordered input batch before any write.
///
/// Checks the action count, that text actions are non-empty and control-free
/// (literal text never carries Enter/Tab/Escape/C0/C1 controls — those are
/// explicit key actions), and a conservative encoded-size bound. The Agent
/// re-checks the exact encoded bytes after applying the pane's key encodings;
/// keys are at most four bytes, so a batch accepted here is never refused
/// later for size.
pub fn validate_session_input_actions(actions: &[SessionInputAction]) -> Result<(), String> {
    if actions.is_empty() {
        return Err("actions must contain at least one action".to_string());
    }
    if actions.len() > SESSION_INPUT_MAX_ACTIONS {
        return Err(format!(
            "{} actions exceed the {SESSION_INPUT_MAX_ACTIONS}-action limit",
            actions.len()
        ));
    }
    let mut conservative_bytes = 0usize;
    for (index, action) in actions.iter().enumerate() {
        match action {
            SessionInputAction::Text { text } => {
                if text.is_empty() {
                    return Err(format!("action {index} is empty text"));
                }
                if let Some(control) = text.chars().find(|ch| ch.is_control()) {
                    return Err(format!(
                        "action {index} contains the control character U+{:04X}; text actions are \
                         literal and must not carry CR, LF, TAB, ESC or other terminal controls — \
                         use an explicit key action",
                        u32::from(control)
                    ));
                }
                conservative_bytes = conservative_bytes.saturating_add(text.len());
            }
            SessionInputAction::Key { .. } => {
                conservative_bytes = conservative_bytes.saturating_add(4);
            }
        }
    }
    if conservative_bytes > SESSION_INPUT_MAX_BYTES {
        return Err(format!(
            "the batch encodes to more than {SESSION_INPUT_MAX_BYTES} bytes"
        ));
    }
    Ok(())
}

/// How one capture represents the active pane.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionCaptureMode {
    /// Normalized readable text only.
    #[default]
    Text,
    /// A rendered PNG only; no screen text is returned.
    Image,
    /// Text and PNG derived from the same snapshot.
    Both,
}

/// The cursor tmux reported for the captured active pane.
///
/// `known` is false when the pane changed while the snapshot was being read:
/// the text is still a real capture of one moment, but the cursor cannot be
/// claimed as that moment's cursor. It is never invented.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCaptureCursor {
    /// Zero-based row within the visible pane.
    pub row: u16,
    /// Zero-based column within the visible pane.
    pub col: u16,
    /// Whether the reported position is known to belong to the captured screen.
    pub known: bool,
}

/// The normalized text half of a capture.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCaptureText {
    /// The visible pane, physical row breaks preserved, ANSI/OSC/control
    /// sequences removed. Rows are joined with `\n`.
    pub screen: String,
    /// Bounded scrollback above the visible pane, oldest first, physical row
    /// breaks preserved. Empty when no history was requested.
    pub history: String,
    /// True when history was requested but the active pane is on the alternate
    /// screen, whose content has no main-screen history.
    pub history_omitted: bool,
}

/// The rendered image half of a capture.
///
/// `png_b64` is a wire carrier only. The MCP edge decodes it into a native
/// `ImageContent` block and never places base64 in `structuredContent`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCaptureImage {
    /// Always `image/png` in this version.
    pub mime_type: String,
    /// The rendered image's width in pixels.
    pub width_px: u32,
    /// The rendered image's height in pixels.
    pub height_px: u32,
    /// The encoded PNG's byte length.
    pub byte_length: u64,
    /// Glyphs the deterministic renderer had no bitmap for. They are rendered
    /// with a visible fallback and counted here rather than silently dropped.
    pub missing_glyphs: u32,
    /// Style attributes the renderer could not represent (currently italics,
    /// underline, strikethrough and hidden). Counted, not fabricated.
    pub unsupported_styles: u32,
    /// Base64 PNG bytes, carried on the Protocol wire only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub png_b64: Option<String>,
}

/// One immutable observation of a Session's active pane.
///
/// The text and image halves, when both are requested, are derived from the
/// same captured grid and are described by the same geometry/metadata.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionCaptureResponse {
    /// The Session's display name, as the caller addressed it.
    pub name: String,
    /// The durable tmux incarnation that was captured.
    pub instance_id: String,
    /// Opaque observation identity. It names this snapshot; it is not a lock.
    pub snapshot_id: String,
    /// RFC 3339 UTC timestamp of the capture.
    pub captured_at: String,
    /// Which halves this snapshot carries.
    pub mode: SessionCaptureMode,
    /// The visible pane's height in terminal rows.
    pub rows: u16,
    /// The visible pane's width in terminal columns.
    pub cols: u16,
    /// The cursor position and whether it belongs to this snapshot.
    pub cursor: SessionCaptureCursor,
    /// How many history rows the reply actually carries.
    pub history_lines_returned: u32,
    /// True when more history existed above the returned window.
    pub history_truncated: bool,
    /// The normalized text half, when requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<SessionCaptureText>,
    /// The rendered image half, when requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<SessionCaptureImage>,
}

/// `agent.session.capture`'s request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionCapturePayload {
    pub name: String,
    /// The caller-observed durable tmux incarnation. A stale value is a
    /// `conflict`; the replacement is never captured.
    pub expected_instance_id: String,
    #[serde(default)]
    pub mode: SessionCaptureMode,
    /// How many scrollback rows above the visible screen to return.
    #[serde(default)]
    pub history_lines: u32,
}

/// The client's request to `server.session.capture`.
///
/// The Server splits `session_id` into its Agent and native name, authorizes
/// the target, and relays the typed request to the owning Agent.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionCapturePayload {
    pub session_id: String,
    pub expected_instance_id: String,
    #[serde(default)]
    pub mode: SessionCaptureMode,
    #[serde(default)]
    pub history_lines: u32,
}

/// The Server's typed answer to `server.session.capture`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSessionCaptureResponse {
    /// Whether the Server delivered a capture.
    pub success: bool,
    /// Why the call failed, when it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The stable machine-readable classification of `error`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    /// The Agent's snapshot, when the capture succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<SessionCaptureResponse>,
}

/// One ordered input action.
///
/// Text is literal UTF-8 and never carries terminal control bytes; keys are a
/// closed allowlist encoded by the Agent with the pane's current terminal
/// modes. Nothing here can express a shell command, tmux argv or a key not in
/// the allowlist.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum SessionInputAction {
    /// Literal text. No implicit Enter, no shell escaping, no interpolation.
    Text {
        /// Literal UTF-8 text without embedded CR, LF, ESC, or other control bytes.
        text: String,
    },
    /// One supported key, encoded by the Agent.
    Key {
        /// Key name from the closed v1 allowlist (`enter`, `escape`, `tab`, ...).
        key: SessionInputKey,
    },
}

/// The v1 key allowlist.
///
/// The terminal contract treats control bytes as data; Ctrl+C, Ctrl+L and
/// Ctrl+D are ordinary keys here and are never a Nession disconnect. Arrow and
/// Home/End encodings follow the pane's application-cursor mode.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionInputKey {
    Enter,
    Escape,
    Tab,
    Backspace,
    Delete,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Home,
    End,
    PageUp,
    PageDown,
    CtrlC,
    CtrlL,
    CtrlD,
}

/// `agent.session.input`'s request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInputPayload {
    pub name: String,
    /// The caller-observed durable tmux incarnation. A stale value is a
    /// `conflict`; the replacement is never typed into.
    pub expected_instance_id: String,
    /// The whole ordered batch. It is validated in full before any write.
    pub actions: Vec<SessionInputAction>,
    /// Take the ControlLease through the canonical acquisition path when
    /// another participant holds it. Without this, a held lease is a refusal.
    #[serde(default)]
    pub take_control: bool,
}

/// The client's request to `server.session.input`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionInputPayload {
    pub session_id: String,
    pub expected_instance_id: String,
    pub actions: Vec<SessionInputAction>,
    #[serde(default)]
    pub take_control: bool,
}

/// How much of one input batch reached the existing PTY.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionInputDelivery {
    /// Every action was written to the authoritative Session writer.
    Applied,
    /// A prefix was written and a later write failed. `applied_actions` and
    /// `applied_bytes` state the proven prefix; nothing is retried.
    Partial,
    /// Nothing was written. The accompanying typed error says why.
    Refused,
    /// A write started and its completion could not be proven (for example a
    /// transport timeout). Retrying blind is unsafe; observe first.
    Unknown,
}

/// The Agent's receipt for one input batch.
///
/// `applied` means written to the existing PTY through the Session runtime; it
/// does not mean a command ran, succeeded or completed. There is no exit code
/// or CLI-success inference in this contract.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInputResponse {
    /// The Session's display name, as the caller addressed it.
    pub name: String,
    /// The durable tmux incarnation the batch was checked against.
    pub instance_id: String,
    /// Opaque identity of this input batch.
    pub operation_id: String,
    /// How much of the batch reached the existing PTY.
    pub delivery: SessionInputDelivery,
    /// Actions whose write returned as applied to the PTY.
    pub applied_actions: u32,
    /// Bytes proven written to the PTY for the applied prefix.
    pub applied_bytes: u64,
    /// The ControlLease generation this batch used, when one was established.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_generation: Option<u64>,
    /// Why the delivery was not fully applied, when it was not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The stable machine-readable classification of `error`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

/// The Server's typed answer to `server.session.input`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSessionInputResponse {
    /// Whether the Server delivered an input receipt (not necessarily applied).
    pub success: bool,
    /// Why the call failed, when it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The stable machine-readable classification of `error`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    /// The Agent's delivery receipt, when the call reached it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<SessionInputResponse>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSessionInfo {
    pub session_id: String,
    pub agent_id: String,
    pub session_name: String,
    pub status: String,
    pub window_count: u32,
    pub attached_clients: u32,
    /// The active pane's current command. Runtime observation: it changes as
    /// the user runs things and tmux may report nothing.
    ///
    /// On the wire since the list existed; this type did not name it, so a
    /// consumer reading the schema could not know it was there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    /// Durable tmux Session instance identity (`@nession_instance_id`).
    ///
    /// A recyclable `agent_id:session_name` is not an incarnation: this id is
    /// replaced when the name is killed and recreated. Web clients key their
    /// name-addressed projections (Session metadata, #3424) on it, so a list
    /// push that reports a different id invalidates the previous incarnation's
    /// cached context. Absent only for a legacy Session that has not been asked
    /// yet, so an absent value is not an incarnation change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// Bounded work-context summary (#4007), projected from the Agent that
    /// owns the Session. `available` is the Agent's answer; `unavailable` is a
    /// failed lookup and is never an empty task. Omitted when the Server has
    /// no report from a current Agent (legacy or stale).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<SessionMetadataAvailability>,
    /// Verified tmux server instance hosting this Session (#4601). Absent for
    /// a legacy Agent or a primary-only inventory; an opaque `srv_…` id, never
    /// a socket path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_instance_id: Option<String>,
    /// Native tmux session id (`$N`) scoped to `server_instance_id` (#4601).
    /// Never a display name and never used without the server scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_session_id: Option<String>,
    /// The focused Session's Server-owned Project membership (#3082).
    ///
    /// Absent for a Session with no Project. This is durable membership, not an
    /// inference from cwd, Git or the Agent; a newer Session incarnation that
    /// reuses the same `agent_id:session_name` does not inherit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// The membership revision the caller observed (#4234).
    ///
    /// Echo it as `expected_revision` on the next association, change or
    /// removal so a stale editor conflicts instead of silently overwriting a
    /// newer committed membership. `0` is the unassociated token. It is scoped
    /// to the current Session incarnation: a same-name replacement whose
    /// previous binding was invalidated reports `0` for its own absent
    /// membership. Absent from a Server that predates this field; a caller then
    /// omits `expected_revision` and keeps the documented last-writer-wins
    /// compatibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_revision: Option<u64>,
    /// The Agent's current Session Activity level (#3804).
    ///
    /// A fourth, independent dimension; it never rewrites `status`,
    /// connectivity, attachment or `last_activity`. Absent means this Agent has
    /// not reported Activity (a legacy Agent, or one that has not reconciled
    /// yet), which consumers must render as `unknown`, never `idle`. A present
    /// `working` states the Agent's current observation; a Web client still
    /// treats it as unknown when that Agent is offline or stale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<SessionActivityView>,
    /// The explicit parent association of this incarnation (#4729).
    ///
    /// Reported by the owning Agent from the Session's durable
    /// `@nession_parent_*` options; absent means no association (or a legacy
    /// Agent that does not report one — never an inferred link). A Web client
    /// must match **both** ids against a visible row before drawing a
    /// relationship: a same-name replacement is a different incarnation and
    /// must render as an unavailable reference, not as the child's parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionRef>,
    /// Optional authoritative Coding Agent binding & activity projection (#5707),
    /// populated in batch from `session_execution_projections` with zero N+1
    /// provider scans.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coding_agent_binding: Option<SessionCodingAgentBindingProjection>,
    /// Optional durable Worker provenance recorded when this Session was
    /// launched by a Worker (#5770).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_provenance: Option<crate::contracts::worker::v1::SessionWorkerProvenance>,
    /// Optional incarnation-fenced workspace binding (`loc-<uuid>`, checkout mode,
    /// optional worktree) (#5787). `effective_working_dir` is always `None` for Managed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_binding: Option<SessionWorkspaceBinding>,
    pub last_activity: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSessionsListResponse {
    pub sessions: Vec<WebSessionInfo>,
    /// Agents that did not answer a forced refresh, so the caller knows the
    /// list may be incomplete rather than complete-but-empty. Always on this
    /// branch, and never declared until now.
    #[serde(default)]
    pub stale_agents: Vec<String>,
    /// Present only when the Server answered a scoped observation without reconciliation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_live: Option<bool>,
}

/// `client.sessions.list`'s request: empty, and explicitly so.
///
/// The same list as `agent.session.list`, asked at the browser's compat door.
/// It reads nothing off the payload either, and `request: None` would claim the
/// unit has no request rather than an empty one.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClientSessionsListPayload {}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSessionAttachPayload {
    pub session_id: String,
    #[serde(default = "default_attach_mode")]
    pub preferred_mode: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebAttachInfo {
    pub mode: String,
    pub session_id: String,
    pub session_name: String,
    pub agent_address: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSessionCreatePayload {
    pub agent_id: String,
    pub name: String,
    #[serde(default = "default_width")]
    pub width: u16,
    #[serde(default = "default_height")]
    pub height: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    /// The fixed column count this Session should be created at (#2487).
    /// `None` means the Agent's own configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_cols: Option<u16>,
    /// Optional, versioned Sandbox policy binding for this Session (#2681).
    #[cfg_attr(feature = "codegen", ts(skip))]
    #[cfg_attr(feature = "schema", schemars(skip))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<SandboxPolicy>,
    /// Initial Session work context committed by this create (#4081).
    /// Absent preserves the pre-#4081 create exactly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_metadata: Option<SessionInitialMetadata>,
    /// Optional caller-declared parent association (#4729). The browser's
    /// direct create is the same canonical create; it carries the same optional
    /// reference. Absent preserves the pre-#4729 request exactly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionRef>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSessionCreateResponse {
    pub success: bool,
    pub session_id: Option<String>,
    pub error: Option<String>,
    /// The sandbox mechanisms verified in effect, for a sandboxed create.
    #[cfg_attr(feature = "codegen", ts(skip))]
    #[cfg_attr(feature = "schema", schemars(skip))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<SandboxExecutionReport>,
    /// The durable tmux instance identity of the Session this create made
    /// (#4081). Present on success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// The initial work context committed with this create (#4081). Present
    /// only when the request supplied `initial_metadata`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<SessionMetadata>,
    /// The parent association committed with this create (#4729). Present only
    /// when the request supplied `parent`; its absence after a parent request
    /// is an explicit partial outcome, never a silent success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionRef>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSessionKillPayload {
    pub session_id: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSessionKillResponse {
    pub success: bool,
    pub error: Option<String>,
    /// The actionable classification of a refusal (#4302): `conflict` when a
    /// supplied `expected_instance_id` no longer names the current instance,
    /// `not_found` or `unavailable` for the other guarded failures. Absent on
    /// success and on every legacy name-only refusal, whose wire is unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

/// What the Server says when it refuses a session request before answering it.
///
/// The Server has always sent this — eleven handlers reply
/// `{ "status": "error", "message": "…" }` — and no contract in the catalog
/// described it. Two consequences followed: a consumer reading the schema saw
/// only the success shape, and the *second* refusal convention in this tree
/// stayed invisible. The env family refuses with `{ success, error }`; this
/// family refuses with `{ status, message }`. Both are real, neither was
/// declared, and unifying them is a change to a shipped wire that this does not
/// attempt.
///
/// Per family rather than shared, deliberately: `contracts/mod.rs` places a
/// contract by the family its id names, and a cross-family type has no segment
/// to look up — it would be the `misc/` that rule exists to prevent. Two
/// families refusing alike may end up with two identical types; the refusals
/// already say different things, so that is also where a divergence would go.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRefusal {
    /// Always `"error"` today. A string rather than an enum because nothing
    /// branches on its other values yet, and inventing them would be describing
    /// a wire that does not exist.
    pub status: String,
    pub message: String,
    /// Optional stable machine-readable refusal classification (#4832), such
    /// as `scoped_session_capability_required`. Absent on legacy refusals so
    /// existing wire shapes stay byte-identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionListResponse {
    pub sessions: Vec<SessionInfo>,
    /// Agents that did not answer a forced refresh, so the caller knows the
    /// list may be incomplete rather than complete-but-empty.
    ///
    /// Always on this branch — the handler builds it on both paths — and it was
    /// never declared. Its absence from the contract is why `stale_agents`
    /// looked like a field a consumer could not rely on; it is the opposite,
    /// it is always there and the caller is meant to act on it.
    #[serde(default)]
    pub stale_agents: Vec<String>,
}

/// `server.session.list`'s request.
///
/// Both fields optional: the handler reads a missing `agent_id` as "every
/// agent" and a missing `force` as false, and it did so before this type
/// existed. Declaring them required would turn requests the Server accepts into
/// refusals.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServerSessionListPayload {
    /// Scope the list to one agent. Absent means all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Ask every online agent for its live sessions before answering, rather
    /// than answering from the registry. Slower, and the reason `stale_agents`
    /// exists.
    #[serde(default)]
    pub force: bool,
    /// Ask one Agent for its current inventory without writing registry or binding state.
    /// Mutually exclusive with force. Older Servers ignore this field and return a
    /// cached list, so callers must verify the observed_live acknowledgement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observe_live: Option<bool>,
}

/// `server.session.list`'s reply: the list, or the refusal.
///
/// Untagged because the two shapes are **disjoint** — no field is shared, so
/// there is nothing to discriminate on and nothing ambiguous to resolve.
/// Modelling them as one struct with optional fields would assert that
/// `sessions` and `status` can coexist, which they never do.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ServerSessionListReply {
    /// `WebSessionsListResponse`, not `SessionListResponse`. The two look like
    /// the same idea and are not: `session_to_json` sends
    /// `session_id`/`session_name`/`status`/`last_activity`, while
    /// `SessionInfo` uses `name`/`created_at`/`width`/`height`. Naming the
    /// wrong one would have asserted a shape the handler has never produced.
    Listed(WebSessionsListResponse),
    Refused(SessionRefusal),
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionCreateResponse {
    pub name: String,
    /// Non-fatal warnings from materializing the initial Environment Binding.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// The sandbox mechanisms verified in effect, for a sandboxed create.
    #[cfg_attr(feature = "codegen", ts(skip))]
    #[cfg_attr(feature = "schema", schemars(skip))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<SandboxExecutionReport>,
    /// The Agent-owned writable workspace for a Managed create (#3062).
    #[cfg_attr(feature = "codegen", ts(skip))]
    #[cfg_attr(feature = "schema", schemars(skip))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// The durable tmux instance identity of the Session this create made
    /// (#4081). Present on success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// The initial work context committed with this create (#4081). Present
    /// only when the request supplied `initial_metadata`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<SessionMetadata>,
    /// The parent association committed with this create (#4729). Present only
    /// when the request supplied `parent`; the Agent writes it before reporting
    /// success, so a requested parent missing here is a partial outcome the
    /// caller must not treat as committed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionRef>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionKillResponse {
    /// The tmux Session name that was killed.
    pub name: String,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientAttachResponse {
    pub session_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller_client_id: Option<String>,
    /// The subscription holding the lease, when it states one.
    ///
    /// `controller_client_id` names the browser; same-origin tabs share it, so
    /// a tab can tell whether it is *the* controller only by comparing this
    /// value with the `subscription_id` it attached under. Absent means the
    /// provider predates subscription identity, and the client must fall back
    /// to the client-id comparison.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller_subscription_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_cursor: Option<u64>,
    /// Issued by the Agent on every attach/replacement, unrelated to the
    /// controller's ControlLease generation. Absent for legacy providers.
    /// This value is *not* evidence of a parsed stream/checkpoint cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscriber_generation: Option<u64>,
    /// The agent's input epoch and applied cursor, stated on attach (#1307).
    ///
    /// This is the **reconcile**, and it is here rather than on a wire of its
    /// own because a client that has just attached is exactly the client that
    /// does not know what became of the input it had in flight: its transport
    /// was rebuilt, and the frames it had sent on the old one may or may not
    /// have reached the PTY. The answer it needs is two numbers it would
    /// otherwise have to ask for separately, at the one moment it is certain to
    /// ask — and asking separately would need its own request, its own
    /// timeout, and its own ordering against the first input frame.
    ///
    /// Absent means **not stated**, never zero (#1304): a provider that holds
    /// no input state for this session — an agent built before this field
    /// existed — omits both, and a client that gets neither knows only that it
    /// cannot prove anything, which is the honest reading.
    ///
    /// A stated epoch that differs from the one a client is holding is the
    /// **delivery-unknown** signal: the agent that would have to say whether
    /// the pending bytes landed is gone, and its answer died with it. A client
    /// must not replay that input automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_applied_through: Option<u64>,
    /// The Session's authoritative fixed column count (#2487).
    ///
    /// The Agent owns the tmux pane and therefore the Session's width. A
    /// client whose build embedded a different value renders this grid rather
    /// than resizing the shared pane: only rows follow the active client's
    /// viewport. Absent from an Agent built before this field, in which case
    /// the client keeps its own build configuration and the Agent still
    /// ignores any column change on resize.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_cols: Option<u16>,
    /// What this Agent's terminal subscription supports beyond the v1 units
    /// (#2877).
    ///
    /// Notification-only capabilities have no manifest entry: a notification
    /// is not a Protocol Unit, so the attach reply is the negotiation point.
    /// Absent means a provider built before this field — the client keeps the
    /// v1 `agent.terminal.output.applied` request/reply and must not send the
    /// response-less progress notification. The Relay forwards this list
    /// verbatim; it does not add, remove or validate entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_capabilities: Option<Vec<String>>,
}

#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientDetachResponse {
    pub session_name: String,
}

// ============================================================================
// Process discovery (#2514)
// ============================================================================
//
// A Session's process membership is *observed*, never asserted. `complete`
// means complete only for the dedicated resource domain the Agent could verify
// at snapshot time — never for every process the Session ever launched. The
// words in the reason codes are the contract; the UI displays them rather than
// inventing a friendlier story.

/// How one Pane's process membership was resolved for a snapshot.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessDiscoveryMethod {
    /// A verified tmux/systemd per-Pane cgroup was read recursively.
    Cgroup,
    /// OS process enumeration plus PID/PPID recursion.
    ProcessTree,
    /// Neither could be used; the Pane reports why in its reason codes.
    Unavailable,
}

/// How much of one Pane's membership the snapshot could observe.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessCoverage {
    /// The observed dedicated resource domain was read without truncation.
    Complete,
    /// Some association evidence exists, but the result is not exhaustive.
    Partial,
    /// No process membership could be established for this Pane.
    Unavailable,
}

/// The state of one sampled metric.
///
/// `zero` is not a state: zero is a sampled value. Unsupported, denied,
/// unknown and stale are separate answers so a consumer cannot render "the
/// kernel would not tell us" as "the process used nothing".
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessMetricState {
    Sampled,
    Unsupported,
    Denied,
    Unknown,
    Stale,
}

/// One process metric: a value when it was sampled, otherwise why not.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessMetric {
    /// The sampled value in the unit the field name states. `None` whenever
    /// `state` is not `sampled`; a sampled metric may still be absent when the
    /// kernel exposes no counter at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    pub state: ProcessMetricState,
    /// A stable reason code, when the state is not `sampled`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ProcessMetric {
    /// A metric that was observed.
    #[must_use]
    pub fn sampled(value: f64) -> Self {
        Self {
            value: Some(value),
            state: ProcessMetricState::Sampled,
            reason: None,
        }
    }

    /// A metric that could not be observed, with a stable reason code.
    #[must_use]
    pub fn unavailable(state: ProcessMetricState, reason: impl Into<String>) -> Self {
        Self {
            value: None,
            state,
            reason: Some(reason.into()),
        }
    }
}

/// One discovered process inside one Pane's membership.
///
/// `pid` alone is not identity: PID reuse is why `start_time_ms` travels with
/// it, and why a process whose start time cannot be read is reported with
/// `None` rather than a guessed value.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiscoveredProcess {
    pub pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_pid: Option<u32>,
    /// Wall-clock process start time, epoch milliseconds. With `pid`, identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tty: Option<String>,
    /// OS session id, lower-confidence association evidence only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sid: Option<u32>,
    /// OS process-group id, lower-confidence association evidence only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pgid: Option<u32>,
    /// Executable name or path, bounded by the Agent.
    pub executable: String,
    /// Sanitized executable + argv display, bounded by the Agent. Empty when
    /// the command could not be read; `command_state` then says why.
    pub command: String,
    /// Whether the command display was read. A denied command is not an empty
    /// one: the UI must be able to say "not readable" rather than "no command".
    pub command_state: ProcessMetricState,
    /// A stable reason code when `command_state` is not `sampled`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_reason: Option<String>,
    /// Whether at least one argument was replaced before the Agent→Server hop.
    pub redacted: bool,
    /// Whether the display was cut to the Agent's byte/argument budget.
    pub truncated: bool,
    /// Percentage of **one logical CPU**; values above 100 are valid.
    pub cpu_percent: ProcessMetric,
    /// Resident set size in MiB. Not virtual size.
    pub rss_mib: ProcessMetric,
    pub threads: ProcessMetric,
    /// Wall-clock lifetime at snapshot time, milliseconds.
    pub elapsed_ms: ProcessMetric,
    /// Read throughput in KiB/s over the documented sampling window.
    pub io_read_kib_per_s: ProcessMetric,
    /// Write throughput in KiB/s over the documented sampling window.
    pub io_write_kib_per_s: ProcessMetric,
}

/// One Pane's membership at snapshot time.
///
/// Linked tmux Windows are one Pane with several Session memberships, so the
/// same Pane and its processes are never listed twice. `session_ids` and
/// `session_names` are parallel and carry every Session that links this Window.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaneProcessSnapshot {
    pub session_ids: Vec<String>,
    pub session_names: Vec<String>,
    pub window_id: String,
    pub window_index: i32,
    pub window_name: String,
    pub pane_id: String,
    pub pane_index: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_tty: Option<String>,
    pub method: ProcessDiscoveryMethod,
    pub coverage: ProcessCoverage,
    /// Stable codes such as `no_dedicated_cgroup`, `cgroup_unreadable`,
    /// `shared_cgroup`, `pane_process_missing`, `process_table_unavailable`
    /// and `process_limit_reached`.
    #[serde(default)]
    pub reason_codes: Vec<String>,
    pub processes: Vec<DiscoveredProcess>,
}

/// The bounds the Agent applied to one snapshot.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessDiscoveryLimits {
    pub max_processes: u32,
    pub max_depth: u32,
    pub cpu_window_ms: u64,
}

/// One Session's process snapshot.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessSnapshot {
    /// The Session this snapshot was scoped to. Panes may also belong to other
    /// sessions through linked Windows; that is stated per Pane.
    pub session_name: String,
    /// Snapshot wall-clock time, epoch milliseconds.
    pub snapshot_at_ms: i64,
    /// `linux`, `macos`, or `other`.
    pub platform: String,
    /// Every method that contributed to this snapshot, deduplicated.
    pub methods: Vec<ProcessDiscoveryMethod>,
    pub panes: Vec<PaneProcessSnapshot>,
    /// Whether any Pane result was cut by a bound.
    pub truncated: bool,
    pub limits: ProcessDiscoveryLimits,
}

/// `agent.session.processes` — the Server asks an Agent for a read-only
/// snapshot of one Session's process membership.
///
/// The Agent scopes the answer to the named Session on its own private tmux
/// server; it never enumerates host-wide processes for a user-facing request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerSessionProcessesPayload {
    /// Injected by the Server's command broker, like every `agent.*` command.
    pub request_id: String,
    pub session_name: String,
}

/// `server.session.processes` — a browser asks for one Session's snapshot.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientSessionProcessesPayload {
    /// `agent_id:session_name`, the registry key the Session list already uses.
    pub session_id: String,
}

/// `server.session.processes`'s successful reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionProcessesResponse {
    pub snapshot: ProcessSnapshot,
}

/// `server.session.processes`'s reply: the snapshot, or the refusal.
///
/// Untagged for the same reason `ServerSessionListReply` is: `snapshot` and
/// `status` are disjoint, so there is nothing to discriminate on.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ServerSessionProcessesReply {
    Snapshot(SessionProcessesResponse),
    Refused(SessionRefusal),
}

// ---------------------------------------------------------------------------
// Session metadata (#2789)
//
// User-facing work context owned by the Session, independent of the tmux name
// and of every runtime fact (status, cwd, foreground command, attachment).
// `revision == 0` is the absent-metadata (legacy) state; the first successful
// update creates revision 1. Updates are full replacements of the three user
// fields and must name the revision the caller read.
// ---------------------------------------------------------------------------

/// Maximum title length, counted in Unicode scalar values.
pub const SESSION_METADATA_TITLE_MAX_CHARS: usize = 120;
/// Maximum description length, counted in Unicode scalar values.
pub const SESSION_METADATA_DESCRIPTION_MAX_CHARS: usize = 2_000;
/// Maximum length of one tag, counted in Unicode scalar values.
pub const SESSION_METADATA_TAG_MAX_CHARS: usize = 32;
/// Maximum number of tags on one Session.
pub const SESSION_METADATA_TAG_LIMIT: usize = 12;

/// Session-owned display context: what the work is about.
///
/// Not a runtime observation. `title` is a display alias, never a rename of the
/// tmux Session; `session_id` and the underlying tmux name are unchanged when
/// it is edited. `created_at` is present only after metadata was first saved.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMetadata {
    /// 0 means no metadata has been recorded (a legacy Session).
    pub revision: u64,
    /// Display alias shown in navigation; never a tmux rename. Absent is the
    /// tmux-name fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// What this work is about, in the user's or AI's own words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// User-chosen labels, normalized and case-insensitively unique.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Unix seconds when the first revision was saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<u64>,
    /// Unix seconds of the last committed revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
}

impl SessionMetadata {
    /// The display name a navigation row uses: the title when it is non-empty,
    /// otherwise the Session's tmux name (the caller supplies it).
    pub fn display_title<'a>(&'a self, session_name: &'a str) -> &'a str {
        self.title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .unwrap_or(session_name)
    }
}

/// Initial Session work context supplied at creation (#4081).
///
/// Input only. `revision`, timestamps and the tmux instance identity are
/// owner-written and are **not** fields of this type: supplying one is an
/// unknown field and is refused. The values pass through the same
/// [`validate_session_metadata`] normalization and bounds as every update
/// surface, and are committed by the Agent as the new incarnation's revision 1
/// before the create reports success.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionInitialMetadata {
    /// Display alias for the Session. Absent or `null` means unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Longer work-context text. Absent or `null` means unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Ordered tags; an empty list means no tags.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

impl SessionInitialMetadata {
    /// Validate and normalize through the one shared metadata contract.
    pub fn normalized(&self) -> Result<NormalizedSessionMetadata, SessionMetadataValidationError> {
        validate_session_metadata(
            self.title.as_deref(),
            self.description.as_deref(),
            &self.tags,
        )
    }
}

/// `agent.session.metadata.get`'s request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMetadataGetPayload {
    pub name: String,
}

/// `agent.session.metadata.update`'s request.
///
/// A full replacement: absent title/description clear them, absent tags empty
/// the list. `expected_revision` is the revision the caller last read (0 for a
/// Session with no metadata yet).
///
/// `expected_instance_id` is an optional incarnation precondition (#4007).
/// Present: the update commits only while the public name still names exactly
/// that durable tmux instance, so a caller that read incarnation A can never
/// write a same-name replacement B. Absent: the legacy Web behavior is
/// unchanged.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMetadataUpdatePayload {
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub expected_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_instance_id: Option<String>,
}

/// `agent.session.metadata.patch`'s request (#4007).
///
/// A partial update resolved against the current metadata by the Agent, the
/// metadata's only writer. The incarnation and revision preconditions are
/// required: a partial update that did not read the current state has no safe
/// merge base.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMetadataPatchPayload {
    pub name: String,
    /// The durable tmux instance the caller last read. A different current
    /// instance is refused as a `conflict`; the successor's metadata is never
    /// touched.
    pub expected_instance_id: String,
    /// The revision the caller last read. Resolved against the same current
    /// metadata as the patch.
    pub expected_revision: u64,
    pub patch: SessionMetadataPatch,
}

/// One partial metadata update (#4007).
///
/// Per field, three states are distinct:
///
/// * omitted — preserve the current value;
/// * explicit `null` (title/description) — clear it;
/// * a value — replace it.
///
/// `tags` is a whole-list replacement: omitted preserves, `[]` clears.
/// The Agent resolves the patch against the current metadata under the same
/// revision/instance guard as a full update, so a concurrent write is a
/// `conflict` rather than a last-writer-wins merge.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionMetadataPatch {
    /// Omitted preserves, explicit `null` clears, a string replaces.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_patch_field"
    )]
    pub title: Option<Option<String>>,
    /// Omitted preserves, explicit `null` clears, a string replaces.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_patch_field"
    )]
    pub description: Option<Option<String>>,
    /// Omitted preserves; `[]` clears; a list replaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
}

/// Distinguish an explicit `null` patch field from an omitted one.
///
/// Serde's derived handling of `Option<Option<T>>` collapses both to `None`;
/// this deserializer is only called when the field is present, so a present
/// `null` becomes `Some(None)` and a present value `Some(Some(value))`.
fn deserialize_patch_field<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

impl SessionMetadataPatch {
    /// No field was named: there is nothing to resolve or commit.
    pub fn is_empty(&self) -> bool {
        self.title.is_none() && self.description.is_none() && self.tags.is_none()
    }

    /// Resolve this patch against the current metadata.
    ///
    /// Pure: the caller supplies the metadata it read under the same guard in
    /// which it will write the result.
    pub fn apply(
        &self,
        current: &SessionMetadata,
    ) -> (Option<String>, Option<String>, Vec<String>) {
        let title = match &self.title {
            None => current.title.clone(),
            Some(None) => None,
            Some(Some(title)) => Some(title.clone()),
        };
        let description = match &self.description {
            None => current.description.clone(),
            Some(None) => None,
            Some(Some(description)) => Some(description.clone()),
        };
        let tags = self.tags.clone().unwrap_or_else(|| current.tags.clone());
        (title, description, tags)
    }
}

/// `server.session.metadata.get`'s request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSessionMetadataGetPayload {
    pub session_id: String,
}

/// `server.session.metadata.update`'s request.
///
/// `expected_instance_id` is the Web-safe counterpart of the Agent
/// precondition (#4007): when present, the Server forwards it and the Agent
/// refuses a write aimed at a same-name replacement.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSessionMetadataUpdatePayload {
    pub session_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub expected_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_instance_id: Option<String>,
}

/// `server.session.metadata.patch`'s request (#4007).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebSessionMetadataPatchPayload {
    pub session_id: String,
    pub expected_instance_id: String,
    pub expected_revision: u64,
    pub patch: SessionMetadataPatch,
}

/// `server.session.project.set`'s request (#3082).
///
/// A whole replacement of one Session's Project membership: `project_id: Some`
/// associates or changes it, `None` removes it. `expected_revision` guards a
/// concurrent change: `Some(revision)` commits only while that exact
/// membership revision is still current, `0` is the unassociated token and
/// matches a Session that is currently unassociated, and `None` is
/// last-writer-wins. A revision is never reused after a removal, so a stale
/// nonzero value is a `conflict` instead of overwriting a newer association
/// (#3661). A fresh caller learns the token from its own last successful
/// reply or from the Session read model's `project_revision`.
///
/// `expected_instance_id` is an optional incarnation precondition (#4234).
/// Present: the write commits only while the public name still names exactly
/// that durable tmux instance, so an editor that observed incarnation A can
/// never overwrite a same-name replacement's membership. Absent: the legacy
/// Web behavior is unchanged.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionProjectBindingUpdatePayload {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_instance_id: Option<String>,
}

/// `server.session.project.set`'s reply.
///
/// `error_kind` is the actionable classification the Web renders: `invalid`,
/// `unauthorized`, `conflict`, `not_found` or `unavailable`. `revision` is the
/// new membership revision on success (0 means unassociated; a later
/// association continues the stored generation instead of restarting at 1,
/// #3661). On a `conflict`, `revision` carries the current token the caller can
/// guard an intentional retry with (#4234).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionProjectBindingResponse {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

/// The shared answer for both metadata operations, at both ends.
///
/// `error_kind` is the actionable classification the Web renders:
/// `invalid`, `conflict`, `not_found` or `unavailable`. `error` carries the
/// human-readable detail; `metadata` is present only on success.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMetadataResponse {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<SessionMetadata>,
    /// The durable tmux instance this answer describes (#4007).
    ///
    /// Present on success, alongside `metadata`; a caller uses it as the
    /// `expected_instance_id` of its next guarded write. Absent on failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
}

impl SessionMetadataResponse {
    /// A successful answer for one incarnation.
    pub fn success_for(instance_id: String, metadata: SessionMetadata) -> Self {
        Self {
            success: true,
            error: None,
            error_kind: None,
            metadata: Some(metadata),
            instance_id: Some(instance_id),
        }
    }
}

/// The bounded work-context summary a Session list may carry (#4007).
///
/// Deliberately excludes `description` (returned only by the metadata Get) and
/// the timestamps: a list needs enough to identify the current work, not the
/// whole record.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMetadataSummary {
    /// 0 means confirmed-empty (a legacy Session), not unavailable.
    pub revision: u64,
    /// The display title; absent falls back to the tmux Session name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The Session's labels, in their stored order.
    #[serde(default)]
    pub tags: Vec<String>,
}

impl SessionMetadata {
    /// Project the list-safe summary of this record.
    pub fn summary(&self) -> SessionMetadataSummary {
        SessionMetadataSummary {
            revision: self.revision,
            title: self.title.clone(),
            tags: self.tags.clone(),
        }
    }
}

/// Whether a Session list's metadata summary is the Agent's answer or unknown.
///
/// A failed lookup is never rendered as an empty task: `unavailable` is a
/// distinct state from a confirmed revision-0 answer (#4007 SC-04).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMetadataAvailability {
    /// `available` when the Agent read the metadata; `unavailable` when the
    /// lookup failed. Never render `unavailable` as an empty task.
    pub state: SessionMetadataState,
    /// The bounded summary. Present only when `state` is `available`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<SessionMetadataSummary>,
}

impl SessionMetadataAvailability {
    /// The Agent's answer, including a confirmed revision-0 record.
    pub fn available(summary: SessionMetadataSummary) -> Self {
        Self {
            state: SessionMetadataState::Available,
            summary: Some(summary),
        }
    }

    /// A failed lookup; never a fabricated empty record.
    pub fn unavailable() -> Self {
        Self {
            state: SessionMetadataState::Unavailable,
            summary: None,
        }
    }
}

/// The two availability states a Session list may report (#4007 SC-04).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionMetadataState {
    /// The Agent read the Session's metadata; revision 0 is confirmed empty.
    Available,
    /// The Agent could not read this Session's metadata. Never "empty".
    Unavailable,
}

/// Bounds/normalization failure for a metadata update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionMetadataValidationError {
    TitleTooLong { max: usize },
    DescriptionTooLong { max: usize },
    TooManyTags { max: usize },
    TagTooLong { index: usize, max: usize },
    EmptyTag { index: usize },
    DuplicateTag { index: usize },
}

impl SessionMetadataValidationError {
    /// One sentence naming the offending value and its bound.
    pub fn message(&self) -> String {
        match self {
            Self::TitleTooLong { max } => {
                format!("title must be at most {max} characters")
            }
            Self::DescriptionTooLong { max } => {
                format!("description must be at most {max} characters")
            }
            Self::TooManyTags { max } => format!("at most {max} tags are allowed"),
            Self::TagTooLong { index, max } => {
                format!("tag {} must be at most {max} characters", index + 1)
            }
            Self::EmptyTag { index } => format!("tag {} cannot be empty", index + 1),
            Self::DuplicateTag { index } => {
                format!("tag {} duplicates an earlier tag", index + 1)
            }
        }
    }
}

impl std::fmt::Display for SessionMetadataValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for SessionMetadataValidationError {}

/// The creation-time Session name policy (#4614).
///
/// A Session name is also the raw key for Agent-owned per-Session state
/// (`<agent>/env-bindings/<session>/`). macOS APFS folds case, so two names
/// that differ only by case would share one state directory. New names are
/// therefore lowercase slugs; mixed-case Sessions created before this policy
/// remain addressable but cannot be created again.
pub const SESSION_NAME_RULE: &str = "Session names must start with a lowercase letter or digit and contain only lowercase letters, digits, '.', '_' and '-'";

/// A creation-time name that [`validate_session_name`] refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionNameValidationError {
    /// The caller supplied no name at all.
    Empty,
    /// The name is outside the lowercase-slug policy.
    Invalid,
}

impl SessionNameValidationError {
    /// One sentence the Server and Agent can return to the caller.
    pub fn message(&self) -> &'static str {
        match self {
            Self::Empty => "Session name is required",
            Self::Invalid => SESSION_NAME_RULE,
        }
    }
}

impl std::fmt::Display for SessionNameValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for SessionNameValidationError {}

/// Validate a name for a **new** Session.
///
/// Only creation is constrained. Reads, attach, kill, metadata and ENV routes
/// keep accepting names created before this policy.
pub fn validate_session_name(name: &str) -> Result<(), SessionNameValidationError> {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err(SessionNameValidationError::Empty);
    };
    let first_ok = first.is_ascii_lowercase() || first.is_ascii_digit();
    let rest_ok = chars.all(|character| {
        character.is_ascii_lowercase()
            || character.is_ascii_digit()
            || matches!(character, '.' | '_' | '-')
    });
    if first_ok && rest_ok {
        Ok(())
    } else {
        Err(SessionNameValidationError::Invalid)
    }
}

/// Longest accepted canonical Session address in a [`SessionRef`].
///
/// The address is the canonical Session id owned by #4601: either the legacy
/// `<agent_id>:<session_name>` form or a scoped `s1_…` object. A scoped id is
/// base64url over a bounded JSON object; this pre-decode bound keeps a claimed
/// reference from becoming an unbounded blob in a list projection, while
/// [`decode_session_id`] owns the actual shape validation.
pub const SESSION_REF_SESSION_ID_MAX_CHARS: usize = 4096;

/// A [`SessionRef`] that cannot name a canonical Session incarnation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionRefValidationError {
    /// No address at all.
    EmptySessionId,
    /// The address is too long, or is neither a canonical legacy
    /// `agent_id:session_name` address nor a well-formed scoped Session id
    /// under the #4601 codec.
    InvalidSessionId,
    /// No durable incarnation at all.
    EmptyInstanceId,
    /// The incarnation is not the canonical durable form (a lowercase
    /// hyphenated UUID, the only shape `@nession_instance_id` stores).
    InvalidInstanceId,
    /// A scoped address carries a different incarnation than the sibling
    /// `instance_id`, so the two identifiers name different Sessions.
    InstanceMismatch,
}

impl SessionRefValidationError {
    /// One sentence the Server and Agent can return to the caller.
    pub fn message(&self) -> &'static str {
        match self {
            Self::EmptySessionId => "parent.session_id is required",
            Self::InvalidSessionId => {
                "parent.session_id must be a canonical Session address without control characters"
            }
            Self::EmptyInstanceId => "parent.instance_id is required",
            Self::InvalidInstanceId => {
                "parent.instance_id must be the durable lowercase hyphenated UUID of the parent Session"
            }
            Self::InstanceMismatch => {
                "parent.session_id names a different incarnation than parent.instance_id"
            }
        }
    }
}

impl std::fmt::Display for SessionRefValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for SessionRefValidationError {}

/// Whether `value` is the canonical durable incarnation form.
///
/// The same shape the Agent's `@nession_instance_id` stores: a lowercase
/// hyphenated UUID. Accepting anything else would let a reference claim an
/// identity no Session can ever have.
fn is_canonical_instance_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(byte),
        })
}

/// Validate the shape of a declared parent reference (#4729).
///
/// This is shape only. Whether the reference is the Session's own address, or
/// names an incarnation the Server can verify, is decided by the owner that
/// knows the child and the accessible inventory; a name is never resolved to
/// "the Session that holds it now".
pub fn validate_session_ref(reference: &SessionRef) -> Result<(), SessionRefValidationError> {
    let session_id = reference.session_id.trim();
    if session_id.is_empty() {
        return Err(SessionRefValidationError::EmptySessionId);
    }
    if session_id.chars().count() > SESSION_REF_SESSION_ID_MAX_CHARS
        || session_id.chars().any(char::is_control)
    {
        return Err(SessionRefValidationError::InvalidSessionId);
    }
    let instance_id = reference.instance_id.trim();
    if instance_id.is_empty() {
        return Err(SessionRefValidationError::EmptyInstanceId);
    }
    if !is_canonical_instance_id(instance_id) {
        return Err(SessionRefValidationError::InvalidInstanceId);
    }
    // The address is the canonical Session id owned by #4601. Decoding here
    // reuses that owner instead of maintaining a second route parser, and a
    // scoped id's embedded incarnation must agree with the sibling field.
    match decode_session_id(session_id) {
        Ok(DecodedSessionId::Legacy(_)) => Ok(()),
        Ok(DecodedSessionId::Scoped(identity)) => {
            if identity.session_instance_id == instance_id {
                Ok(())
            } else {
                Err(SessionRefValidationError::InstanceMismatch)
            }
        }
        Err(_) => Err(SessionRefValidationError::InvalidSessionId),
    }
}

/// The normalized user fields a successful update persists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedSessionMetadata {
    pub title: Option<String>,
    pub description: Option<String>,
    pub tags: Vec<String>,
}

fn trimmed_nonempty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Validate and normalize a metadata update.
///
/// Title and description are trimmed; an empty result is absent (the Session
/// falls back to its tmux name). Tags are trimmed, empty tags are rejected,
/// case-insensitively unique, and keep their first-seen order. Lengths count
/// Unicode scalar values, not bytes, so a bound is the same for every script.
pub fn validate_session_metadata(
    title: Option<&str>,
    description: Option<&str>,
    tags: &[String],
) -> Result<NormalizedSessionMetadata, SessionMetadataValidationError> {
    let title = trimmed_nonempty(title);
    if let Some(title) = &title {
        if title.chars().count() > SESSION_METADATA_TITLE_MAX_CHARS {
            return Err(SessionMetadataValidationError::TitleTooLong {
                max: SESSION_METADATA_TITLE_MAX_CHARS,
            });
        }
    }

    let description = trimmed_nonempty(description);
    if let Some(description) = &description {
        if description.chars().count() > SESSION_METADATA_DESCRIPTION_MAX_CHARS {
            return Err(SessionMetadataValidationError::DescriptionTooLong {
                max: SESSION_METADATA_DESCRIPTION_MAX_CHARS,
            });
        }
    }

    if tags.len() > SESSION_METADATA_TAG_LIMIT {
        return Err(SessionMetadataValidationError::TooManyTags {
            max: SESSION_METADATA_TAG_LIMIT,
        });
    }

    let mut normalized: Vec<String> = Vec::with_capacity(tags.len());
    let mut seen: Vec<String> = Vec::with_capacity(tags.len());
    for (index, tag) in tags.iter().enumerate() {
        let tag = tag.trim();
        if tag.is_empty() {
            return Err(SessionMetadataValidationError::EmptyTag { index });
        }
        if tag.chars().count() > SESSION_METADATA_TAG_MAX_CHARS {
            return Err(SessionMetadataValidationError::TagTooLong {
                index,
                max: SESSION_METADATA_TAG_MAX_CHARS,
            });
        }
        let folded = tag.to_lowercase();
        if seen.iter().any(|existing| existing == &folded) {
            return Err(SessionMetadataValidationError::DuplicateTag { index });
        }
        seen.push(folded);
        normalized.push(tag.to_string());
    }

    Ok(NormalizedSessionMetadata {
        title,
        description,
        tags: normalized,
    })
}

// ---------------------------------------------------------------------------
// Sandbox capability commands (#3124)
//
// The capability is addressed at one Session; the Agent resolves the
// authenticated Session's *active Pane* itself. The Server never names a Pane
// or an execution and never interprets a policy: it authorizes the client,
// checks the registered Session/Agent and forwards the typed draft.
//
// `enter_id` is the client's idempotency key. It travels in the payload
// because the Server's command broker injects its own `request_id` for
// correlation, and the two identities must not be conflated.
// ---------------------------------------------------------------------------

/// `server.session.sandbox.context` — a browser asks for the active Pane's
/// Sandbox context.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSessionSandboxContextPayload {
    /// `agent_id:session_name`, the registry key the Session list already uses.
    pub session_id: String,
    /// Digests whose Agent cache state this read should include.
    #[serde(default)]
    pub cache_digests: Vec<String>,
}

/// `server.session.sandbox.context`'s reply: the context, or the refusal.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxContextResponse {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<SandboxCurrentContext>,
    /// Per-digest Agent cache observations for `cache_digests`.
    #[serde(default)]
    pub cache_statuses: Vec<crate::contracts::image::v1::ImageCacheStatus>,
    /// Per-digest authoritative transfer/verification observations (#3412).
    /// Additive to `cache_statuses`; consumers that need bytes/activity read
    /// this list.
    #[serde(default)]
    pub cache_observations: Vec<crate::contracts::image::v1::ImageCacheObservation>,
}

/// `agent.session.sandbox.context` — the Server asks the Session's Agent.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerSessionSandboxContextPayload {
    /// Injected by the Server's command broker, like every `agent.*` command.
    pub request_id: String,
    pub session_name: String,
    #[serde(default)]
    pub cache_digests: Vec<String>,
}

/// The explicit user-authorized action for one Image identity in the current
/// Session Agent's cache (#3796).
///
/// The intent is *not* inferred from an observation: a read never downloads,
/// and the user chooses whether an absent digest is fetched, a durable partial
/// is resumed, or a failed identity is retried.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxImagePrepareIntent {
    /// Fetch an absent, resumable or failed identity. A verified identity is
    /// already prepared and is returned unchanged.
    Prepare,
    /// Continue a durable partial from its measured offset.
    Resume,
    /// Re-attempt a failed identity after a corrupted or failed verification.
    Retry,
}

/// `server.session.sandbox.image-prepare` — one explicit prepare/resume/retry
/// of one Image identity in the current Session Agent's cache.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSessionSandboxImagePreparePayload {
    /// `agent_id:session_name`, the registry key the Session list already uses.
    pub session_id: String,
    /// The immutable Manifest identity (or a legacy Blob digest) to prepare.
    pub digest: String,
    pub intent: SandboxImagePrepareIntent,
}

/// `server.session.sandbox.image-prepare`'s reply.
///
/// `observation` is the Agent's authoritative aggregate state for the
/// identity's required closure. `observations` names every observed closure
/// digest so a consumer can show which object is still missing; it never
/// contains a local path or a bearer grant.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxImagePrepareResponse {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<crate::contracts::sandbox::v1::SandboxActionErrorKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation: Option<crate::contracts::image::v1::ImageCacheObservation>,
    #[serde(default)]
    pub observations: Vec<crate::contracts::image::v1::ImageCacheObservation>,
}

/// `agent.session.sandbox.image-prepare` — the Server forwards the authorized
/// identity, the explicit intent and the one scoped grant it minted.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSessionSandboxImagePreparePayload {
    pub request_id: String,
    pub session_name: String,
    pub digest: String,
    pub intent: SandboxImagePrepareIntent,
    /// The Server-authorized objects for this identity. The Agent verifies
    /// every object byte and never invents a route or a digest.
    pub grant: ManagedImageGrant,
}

/// `server.session.sandbox.preflight` — validate one draft against the exact
/// context revision without creating host resources.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSessionSandboxPreflightPayload {
    pub session_id: String,
    /// The context generation the draft was composed against.
    pub generation: String,
    /// The catalog probe generation the draft was composed against. A host
    /// capability change between composition and preflight is stale.
    #[serde(default)]
    pub probe_generation: String,
    pub policy: SandboxPolicyDraft,
    /// Optional image composition for this Enter. Each digest is authorized by
    /// the Server against the authenticated Session before the Agent prepares
    /// it; the Web contract carries no local cache path.
    #[serde(default)]
    pub images: Vec<SandboxImageSelection>,
    /// The Pane's initial working directory. Empty asks the Agent to use the
    /// active Pane's own current directory.
    #[serde(default)]
    pub working_dir: String,
}

/// `agent.session.sandbox.preflight` — the Server forwards the draft.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerSessionSandboxPreflightPayload {
    pub request_id: String,
    pub session_name: String,
    pub generation: String,
    #[serde(default)]
    pub probe_generation: String,
    pub policy: SandboxPolicyDraft,
    /// Metadata only: preflight must not download image bytes. The Agent uses
    /// the role/target/digest shape to validate the composition request and
    /// leaves cache preparation to Enter.
    #[serde(default)]
    pub images: Vec<SandboxImageSelection>,
    /// The Project Existing Location the Server resolved for this Session on
    /// this Agent (#3407). Only the effective `project_location`/`auto`
    /// branch sends it; an explicit managed selection ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_location: Option<String>,
    #[serde(default)]
    pub working_dir: String,
}

/// `server.session.sandbox.enter` — the one explicit Enter mutation.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSessionSandboxEnterPayload {
    pub session_id: String,
    /// The generation returned by the last preflight/context read.
    pub generation: String,
    /// The catalog probe generation the confirmed preflight was bound to.
    #[serde(default)]
    pub probe_generation: String,
    /// Client-minted idempotency key for this Enter attempt.
    pub enter_id: String,
    pub policy: SandboxPolicyDraft,
    /// Optional image composition, independent of the policy draft.
    #[serde(default)]
    pub images: Vec<SandboxImageSelection>,
    #[serde(default)]
    pub working_dir: String,
}

/// `agent.session.sandbox.enter` — the Server forwards the same attempt.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerSessionSandboxEnterPayload {
    pub request_id: String,
    pub session_name: String,
    pub generation: String,
    #[serde(default)]
    pub probe_generation: String,
    pub enter_id: String,
    pub policy: SandboxPolicyDraft,
    /// Server-authorized image grants. The Agent prepares each one in its
    /// durable cache and builds the local composition; the Server never sends
    /// a native cache path.
    #[serde(default)]
    pub images: Vec<ManagedImageGrant>,
    /// The Project Existing Location the Server resolved for this Session on
    /// this Agent (#3407), when the effective Workspace selection is the
    /// Project Location. The Agent re-validates the path at use time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_location: Option<String>,
    #[serde(default)]
    pub working_dir: String,
}

/// `server.session.sandbox.return-to-native` — focus the preserved Native
/// Pane; never a teardown.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSessionSandboxReturnPayload {
    pub session_id: String,
}

/// `agent.session.sandbox.return-to-native` — the Server forwards the intent.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerSessionSandboxReturnPayload {
    pub request_id: String,
    pub session_name: String,
}

/// `server.session.sandbox.focus` — focus one existing, tracked Sandbox Pane.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSessionSandboxFocusPayload {
    pub session_id: String,
    /// The `pane_id` from `SandboxPaneRef`.
    pub pane_id: String,
}

/// `agent.session.sandbox.focus` — the Server forwards the target Pane id.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerSessionSandboxFocusPayload {
    pub request_id: String,
    pub session_name: String,
    pub pane_id: String,
}

// ============================================================================
// Session-scoped EROFS Image mounts & observation (#4887)
// ============================================================================

/// Typed error classification for Session Image mount/unmount/observation.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionImageMountErrorKind {
    Unsupported,
    Unauthorized,
    StaleInstance,
    Conflict,
    NotFound,
    Busy,
    Unavailable,
    Failed,
}

/// Which subsystem owns a logical Image consumer in a Session.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionImageMountSource {
    Manual,
    Sandbox,
    Capability,
}

/// The logical role an Image mount serves for a Session consumer.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionImageMountRole {
    Directory,
    Rootfs,
    OverlayLower,
    Toolchain,
}

/// The execution scope in which an observed path is meaningful.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionImageAccessScope {
    NativeHost,
    SandboxExecution,
}

/// Observed readability/accessibility of a logical Image mount.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionImageAccessibility {
    Verified,
    Unknown,
    Unavailable,
}

/// Whether the Session Image usage observation is complete or partial.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionImageObservationCompleteness {
    Complete,
    Partial,
    Unavailable,
}

/// Business owner of a virtual mount binding (#4930).
///
/// CLI, MCP, and Web are operational entry points only — they never own a mount.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MountOwnerType {
    /// Agent-owned mount binding (survives Session churn; no `session_id` allowed).
    Agent,
    /// Session-owned mount binding fenced by `session_id` and `expected_instance_id`.
    Session,
}

/// Lifecycle / recovery policy of a mount binding (#4930).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MountLifecycle {
    /// Durable binding reconciled across Agent restarts while its owner lives.
    Durable,
    /// Temporary binding adopted only if still live; never resurrected.
    Temporary,
}

/// Observed state of a durable or temporary mount binding (#4930).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MountObservedState {
    Pending,
    Ready,
    Degraded,
    Releasing,
    Released,
    Failed,
    Unknown,
    Stale,
}

/// Application state of Session tool ENV activation for already-running shells (#4930).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MountEnvApplyState {
    NotRequested,
    InSync,
    PendingShell,
    UnsupportedShell,
    Failed,
}

/// Result of optional Session tool ENV activation for a Session mount (#4930).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountEnvActivationResult {
    pub requested: bool,
    pub future_pane_applied: bool,
    pub current_shell_state: MountEnvApplyState,
    #[serde(default)]
    pub bin_paths: Vec<String>,
    #[serde(default)]
    pub conflicts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guidance: Option<String>,
}

/// `server.session.image.mount` — expose an authorized EROFS Image as a
/// read-only local directory for an existing Native Session (#4887, #4930).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSessionImageMountPayload {
    pub session_id: String,
    pub expected_instance_id: String,
    pub request_id: String,
    #[serde(default)]
    pub image_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default)]
    pub replace: bool,
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<MountLifecycle>,
    #[serde(default)]
    pub activate_env: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_via: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_ref: Option<String>,
}

/// `agent.session.image.mount` — Server-authorized (or direct local) mount
/// request forwarded to the owning Agent.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSessionImageMountPayload {
    pub request_id: String,
    pub session_name: String,
    pub expected_instance_id: String,
    pub client_request_id: String,
    #[serde(default)]
    pub image_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_manifest_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<ManagedImageGrant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default)]
    pub replace: bool,
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<MountLifecycle>,
    #[serde(default)]
    pub activate_env: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_via: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_ref: Option<String>,
}

/// Outcome of an acquired (or replayed) manual Session Image mount.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionImageMountResult {
    pub mount_id: String,
    pub session_instance_id: String,
    pub image_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_manifest_digest: Option<String>,
    pub mount_digest: String,
    pub generation: String,
    pub physical_path: String,
    pub access_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    pub read_only: bool,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_type: Option<MountOwnerType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<MountLifecycle>,
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_state: Option<MountObservedState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_activation: Option<MountEnvActivationResult>,
}

/// `server.session.image.mount` / `agent.session.image.mount` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionImageMountResponse {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount: Option<SessionImageMountResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<SessionImageMountErrorKind>,
}

/// `server.session.image.unmount` — release one manual lease owned by the
/// exact Session incarnation (#4887).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSessionImageUnmountPayload {
    pub session_id: String,
    pub expected_instance_id: String,
    pub mount_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
}

/// `agent.session.image.unmount` — Server-forwarded manual unmount request.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSessionImageUnmountPayload {
    pub request_id: String,
    pub session_name: String,
    pub expected_instance_id: String,
    pub mount_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_request_id: Option<String>,
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u64>,
}

/// `server.session.image.unmount` / `agent.session.image.unmount` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionImageUnmountResponse {
    pub success: bool,
    pub mount_id: String,
    pub released: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical_unmounted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_consumers: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<SessionImageMountErrorKind>,
}

/// `server.session.image.mounts` — read-only Session-scoped observation of
/// actual Image usage across manual mounts, Sandbox executions, and
/// Image-backed capabilities (#4887).
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSessionImageMountsPayload {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_instance_id: Option<String>,
}

/// `agent.session.image.mounts` — Server-forwarded observation query.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSessionImageMountsPayload {
    pub request_id: String,
    pub session_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_instance_id: Option<String>,
}

/// One observed logical Image consumer within a Session incarnation.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionImageUse {
    pub mount_id: String,
    pub consumer_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_manifest_digest: Option<String>,
    pub mount_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
    pub source: SessionImageMountSource,
    pub role: SessionImageMountRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_id: Option<String>,
    pub physical_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub access_scope: SessionImageAccessScope,
    pub accessibility: SessionImageAccessibility,
    pub state: String,
    pub mounted: bool,
    pub read_only: bool,
    pub consumer_count: u32,
    pub can_release: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_type: Option<MountOwnerType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<MountLifecycle>,
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_state: Option<MountObservedState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_activated: Option<bool>,
}

/// `server.session.image.mounts` / `agent.session.image.mounts` reply.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionImageMountsResponse {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_instance_id: Option<String>,
    pub observed_at: i64,
    pub completeness: SessionImageObservationCompleteness,
    #[serde(default)]
    pub uses: Vec<SessionImageUse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<SessionImageMountErrorKind>,
}

// ============================================================================
// Session route identity (#4601)
// ============================================================================

/// Wire version of the compact scoped Session id codec.
pub const SESSION_ROUTE_WIRE_VERSION: u32 = 1;

/// Prefix that distinguishes a scoped Session id from the legacy
/// `agent_id:session_name` form.
pub const SCOPED_SESSION_ID_PREFIX: &str = "s1_";

/// Client handshake capability declaring support for opaque `s1_…` scoped
/// Session identities (#4832).
pub const CAPABILITY_SCOPED_SESSION_ID: &str = "session.scoped_id.v1";

/// Typed refusal code emitted when an undeclared consumer attempts to address
/// a scoped external Session id (#4832).
pub const SCOPED_SESSION_CAPABILITY_REQUIRED_CODE: &str = "scoped_session_capability_required";

/// Whether a capability list includes [`CAPABILITY_SCOPED_SESSION_ID`].
pub fn supports_scoped_session_id(capabilities: &[String]) -> bool {
    capabilities
        .iter()
        .any(|cap| cap == CAPABILITY_SCOPED_SESSION_ID)
}

/// Canonical capability negotiation for client auth handshakes (#4832).
///
/// Unknown future capability strings are ignored rather than echoed so a
/// consumer can tell exactly which capabilities the endpoint enforces.
pub fn negotiated_client_capabilities(requested: &[String]) -> Vec<String> {
    if supports_scoped_session_id(requested) {
        vec![CAPABILITY_SCOPED_SESSION_ID.to_string()]
    } else {
        Vec::new()
    }
}

/// Actionable typed refusal sentence for an undeclared scoped Session request.
pub fn scoped_session_capability_refusal_message(session_id: &str) -> String {
    format!(
        "scoped Session '{session_id}' requires client capability '{CAPABILITY_SCOPED_SESSION_ID}' \
         to be declared during authentication"
    )
}

/// Maximum length of an agent id or Session name carried by a route.
pub const SESSION_ROUTE_NAME_MAX: u64 = 1024;

/// The canonical typed identity of one Session (#4601).
///
/// A **legacy** route is the primary Nession Session addressed by
/// `agent_id:session_name`; it carries no server/native scope. A **scoped**
/// route names the verified tmux server instance and the native tmux session
/// id, so two servers holding the same display name remain distinct.
///
/// The display `session_name` is a label. `server_instance_id` is an opaque
/// `srv_…` value derived by the Agent's probe, never a socket path, PID or
/// process start value. `native_session_id` is tmux's own `$N` id, scoped to
/// the server instance; it is never used without that scope.
///
/// This type is the single owner of the route shape. Consumers must use
/// [`encode_session_id`] / [`decode_session_id`] rather than splitting on `:`.
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRoute {
    pub agent_id: String,
    pub session_name: String,
    /// Verified server instance, present together with `native_session_id`
    /// for a scoped route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_instance_id: Option<String>,
    /// Native tmux session id (`$N`) scoped to `server_instance_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_session_id: Option<String>,
    /// Durable tmux Session incarnation (`@nession_instance_id`), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_instance_id: Option<String>,
}

impl SessionRoute {
    /// A legacy primary route (`agent_id:session_name`).
    pub fn primary(
        agent_id: impl Into<String>,
        session_name: impl Into<String>,
        session_instance_id: Option<String>,
    ) -> Self {
        Self {
            agent_id: agent_id.into(),
            session_name: session_name.into(),
            server_instance_id: None,
            native_session_id: None,
            session_instance_id,
        }
    }

    /// A route scoped to one verified server instance.
    pub fn scoped(
        agent_id: impl Into<String>,
        session_name: impl Into<String>,
        server_instance_id: impl Into<String>,
        native_session_id: impl Into<String>,
        session_instance_id: Option<String>,
    ) -> Self {
        Self {
            agent_id: agent_id.into(),
            session_name: session_name.into(),
            server_instance_id: Some(server_instance_id.into()),
            native_session_id: Some(native_session_id.into()),
            session_instance_id,
        }
    }

    /// Whether this route names a non-primary server scope.
    pub fn is_scoped(&self) -> bool {
        self.server_instance_id.is_some() || self.native_session_id.is_some()
    }

    /// Validate the route's shape and bounded field formats.
    ///
    /// A scoped route must carry its durable incarnation: the server/native
    /// pair alone is reused after a kill/recreate, so it is not an identity.
    pub fn validate(&self) -> Result<(), SessionRouteError> {
        validate_route_name("agent_id", &self.agent_id)?;
        validate_route_name("session_name", &self.session_name)?;
        if self.agent_id.contains(':') {
            return Err(SessionRouteError::InvalidAgentId(self.agent_id.clone()));
        }
        match (&self.server_instance_id, &self.native_session_id) {
            (None, None) => {}
            (Some(server), Some(native)) => {
                validate_server_instance_id(server)?;
                validate_native_session_id(native)?;
                let Some(instance) = &self.session_instance_id else {
                    return Err(SessionRouteError::MissingSessionInstanceId);
                };
                validate_session_instance_id(instance)?;
            }
            _ => return Err(SessionRouteError::IncompleteScope),
        }
        if self.server_instance_id.is_none() {
            if let Some(instance) = &self.session_instance_id {
                validate_session_instance_id(instance)?;
            }
        }
        Ok(())
    }

    /// Whether this route is the primary alias for `agent_id`/`session_name`.
    ///
    /// A legacy id resolves only the primary scope; it never falls back to a
    /// same-name foreign server.
    pub fn is_primary_alias_for(&self, agent_id: &str, session_name: &str) -> bool {
        !self.is_scoped() && self.agent_id == agent_id && self.session_name == session_name
    }
}

/// Why a Session id or route was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SessionRouteError {
    /// The agent id is empty or over the bound.
    #[error("invalid agent id: {0}")]
    InvalidAgentId(String),
    /// The display Session name is empty or over the bound.
    #[error("invalid session name: {0}")]
    InvalidSessionName(String),
    /// Server scope and native id must be present together.
    #[error("a scoped Session route requires both server_instance_id and native_session_id")]
    IncompleteScope,
    /// The server instance id is not the opaque `srv_…` form.
    #[error("invalid server instance id: {0}")]
    InvalidServerInstanceId(String),
    /// A scoped route has no durable incarnation, so its identity would be
    /// reusable after a kill/recreate.
    #[error("a scoped Session route requires a durable session_instance_id")]
    MissingSessionInstanceId,
    /// A legacy alias cannot carry an incarnation; encoding one would drop it.
    #[error("a legacy Session id cannot carry a session_instance_id")]
    LegacyRouteCarriesIncarnation,
    /// The native tmux Session id is not `$<digits>`.
    #[error("invalid native tmux Session id: {0}")]
    InvalidNativeSessionId(String),
    /// The durable instance id is not a lowercase hyphenated UUID.
    #[error("invalid Session instance id: {0}")]
    InvalidSessionInstanceId(String),
    /// A scoped id did not decode (base64/JSON/shape).
    #[error("invalid scoped Session id: {0}")]
    InvalidScopedSessionId(String),
    /// A scoped id names a codec version this build does not understand.
    #[error("unsupported scoped Session id version: {0}")]
    UnsupportedScopedSessionIdVersion(u32),
    /// A non-scoped id is not `agent_id:session_name`.
    #[error("legacy Session id {0:?} must have the form agent_id:session_name")]
    MalformedLegacySessionId(String),
}

/// The stable, name-free identity carried by a scoped wire id (#4601).
///
/// A rename changes only the display label; this identity must not. The
/// durable incarnation is part of it, so a kill/recreate of the same native
/// id is a different identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedSessionIdentity {
    /// The owning Agent.
    pub agent_id: String,
    /// The verified opaque tmux server instance.
    pub server_instance_id: String,
    /// tmux's native Session id (`$N`) scoped to that server.
    pub native_session_id: String,
    /// The durable tmux Session incarnation (`@nession_instance_id`).
    pub session_instance_id: String,
}

impl ScopedSessionIdentity {
    /// Validate this identity's bounded formats.
    pub fn validate(&self) -> Result<(), SessionRouteError> {
        validate_route_name("agent_id", &self.agent_id)?;
        if self.agent_id.contains(':') {
            return Err(SessionRouteError::InvalidAgentId(self.agent_id.clone()));
        }
        validate_server_instance_id(&self.server_instance_id)?;
        validate_native_session_id(&self.native_session_id)?;
        validate_session_instance_id(&self.session_instance_id)
    }

    /// Combine this identity with a display name to form a typed route.
    pub fn route_with_name(&self, session_name: impl Into<String>) -> SessionRoute {
        SessionRoute {
            agent_id: self.agent_id.clone(),
            session_name: session_name.into(),
            server_instance_id: Some(self.server_instance_id.clone()),
            native_session_id: Some(self.native_session_id.clone()),
            session_instance_id: Some(self.session_instance_id.clone()),
        }
    }
}

/// A decoded Session id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodedSessionId {
    /// The legacy primary alias.
    Legacy(SessionRoute),
    /// A scoped opaque id's stable identity; the display name is resolved by
    /// the authoritative inventory, never carried by the id.
    Scoped(ScopedSessionIdentity),
}

impl DecodedSessionId {
    /// The legacy route, when this is the primary alias.
    pub fn legacy_route(&self) -> Option<&SessionRoute> {
        match self {
            Self::Legacy(route) => Some(route),
            Self::Scoped(_) => None,
        }
    }

    /// The scoped identity, when this is a scoped id.
    pub fn scoped_identity(&self) -> Option<&ScopedSessionIdentity> {
        match self {
            Self::Scoped(identity) => Some(identity),
            Self::Legacy(_) => None,
        }
    }
}

/// Whether `value` uses the scoped opaque-id form.
///
/// A scoped id is base64url after the prefix, so it never contains `:`. That
/// distinguishes it from a legacy id whose agent id happens to begin with the
/// prefix (`s1_agent:work`), which must keep resolving as the legacy alias.
pub fn is_scoped_session_id(value: &str) -> bool {
    value.starts_with(SCOPED_SESSION_ID_PREFIX) && !value.contains(':')
}

/// Encode the canonical wire id for a route.
///
/// A legacy route keeps the exact `agent_id:session_name` spelling, so existing
/// persistent ids and associations continue to resolve. A scoped route encodes
/// only stable identity — agent, verified server, native Session id and
/// incarnation — in versioned compact JSON under the `s1_` prefix. The display
/// name is deliberately **not** in the id: renaming a tmux Session must not
/// change its identity. The id is opaque to clients but stable for the same
/// identity and distinct for a different server/native/incarnation.
pub fn encode_session_id(route: &SessionRoute) -> Result<String, SessionRouteError> {
    route.validate()?;
    if route.is_scoped() {
        let identity = ScopedSessionIdWire {
            v: SESSION_ROUTE_WIRE_VERSION,
            agent_id: route.agent_id.clone(),
            server_instance_id: route.server_instance_id.clone().unwrap_or_default(),
            native_session_id: route.native_session_id.clone().unwrap_or_default(),
            session_instance_id: route.session_instance_id.clone().unwrap_or_default(),
        };
        let json = serde_json::to_vec(&identity)
            .map_err(|error| SessionRouteError::InvalidScopedSessionId(error.to_string()))?;
        Ok(format!(
            "{SCOPED_SESSION_ID_PREFIX}{}",
            URL_SAFE_NO_PAD.encode(json)
        ))
    } else {
        if route.session_instance_id.is_some() {
            return Err(SessionRouteError::LegacyRouteCarriesIncarnation);
        }
        Ok(format!("{}:{}", route.agent_id, route.session_name))
    }
}

/// Decode a Session id into its canonical typed value.
///
/// Decoding is **parsing, not authorization**: a well-formed scoped id is not
/// proof that the Server issued it or that the target exists. A resolver must
/// check the authoritative inventory/permission before acting.
///
/// A value with the scoped form must decode completely; any failure is a typed
/// refusal, never a fallback to the legacy split. A legacy value splits on the
/// **first** colon only, so a Session name may contain colons.
pub fn decode_session_id(value: &str) -> Result<DecodedSessionId, SessionRouteError> {
    if is_scoped_session_id(value) {
        let payload = value
            .strip_prefix(SCOPED_SESSION_ID_PREFIX)
            .unwrap_or_default();
        let bytes = URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|error| SessionRouteError::InvalidScopedSessionId(error.to_string()))?;
        let wire: ScopedSessionIdWire = serde_json::from_slice(&bytes)
            .map_err(|error| SessionRouteError::InvalidScopedSessionId(error.to_string()))?;
        if wire.v != SESSION_ROUTE_WIRE_VERSION {
            return Err(SessionRouteError::UnsupportedScopedSessionIdVersion(wire.v));
        }
        let identity = ScopedSessionIdentity {
            agent_id: wire.agent_id,
            server_instance_id: wire.server_instance_id,
            native_session_id: wire.native_session_id,
            session_instance_id: wire.session_instance_id,
        };
        identity.validate()?;
        return Ok(DecodedSessionId::Scoped(identity));
    }
    let (agent_id, session_name) = value
        .split_once(':')
        .ok_or_else(|| SessionRouteError::MalformedLegacySessionId(value.to_string()))?;
    let route = SessionRoute::primary(agent_id, session_name, None);
    route.validate()?;
    Ok(DecodedSessionId::Legacy(route))
}

/// Parse only the legacy primary form; a scoped id is refused rather than
/// split.
pub fn parse_legacy_session_id(value: &str) -> Result<SessionRoute, SessionRouteError> {
    if is_scoped_session_id(value) {
        return Err(SessionRouteError::InvalidScopedSessionId(
            "a scoped Session id must be decoded with decode_session_id".to_string(),
        ));
    }
    match decode_session_id(value)? {
        DecodedSessionId::Legacy(route) => Ok(route),
        DecodedSessionId::Scoped(_) => Err(SessionRouteError::MalformedLegacySessionId(
            value.to_string(),
        )),
    }
}

/// Validate a server/native scope pair without building a full route.
///
/// `None`/`None` is the legacy primary form. Any other mix is refused: the two
/// fields are one scope, and accepting half of it would let a consumer
/// recombine halves from different frames.
pub fn validate_session_scope(
    server_instance_id: Option<&str>,
    native_session_id: Option<&str>,
) -> Result<(), SessionRouteError> {
    match (server_instance_id, native_session_id) {
        (None, None) => Ok(()),
        (Some(server), Some(native)) => {
            validate_server_instance_id(server)?;
            validate_native_session_id(native)
        }
        _ => Err(SessionRouteError::IncompleteScope),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScopedSessionIdWire {
    v: u32,
    agent_id: String,
    server_instance_id: String,
    native_session_id: String,
    session_instance_id: String,
}

fn validate_route_name(field: &'static str, value: &str) -> Result<(), SessionRouteError> {
    if value.is_empty() || u64::try_from(value.len()).unwrap_or(u64::MAX) > SESSION_ROUTE_NAME_MAX {
        return Err(match field {
            "agent_id" => SessionRouteError::InvalidAgentId(value.to_string()),
            _ => SessionRouteError::InvalidSessionName(value.to_string()),
        });
    }
    if value.chars().any(char::is_control) {
        return Err(match field {
            "agent_id" => SessionRouteError::InvalidAgentId(value.to_string()),
            _ => SessionRouteError::InvalidSessionName(value.to_string()),
        });
    }
    Ok(())
}

fn validate_server_instance_id(value: &str) -> Result<(), SessionRouteError> {
    let valid = value.strip_prefix("srv_").is_some_and(|hex| {
        hex.len() == 32
            && hex
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    });
    if valid {
        Ok(())
    } else {
        Err(SessionRouteError::InvalidServerInstanceId(
            value.to_string(),
        ))
    }
}

fn validate_native_session_id(value: &str) -> Result<(), SessionRouteError> {
    let valid = value.strip_prefix('$').is_some_and(|digits| {
        !digits.is_empty() && digits.len() <= 20 && digits.bytes().all(|b| b.is_ascii_digit())
    });
    if valid {
        Ok(())
    } else {
        Err(SessionRouteError::InvalidNativeSessionId(value.to_string()))
    }
}

fn validate_session_instance_id(value: &str) -> Result<(), SessionRouteError> {
    // `uuid::Uuid::new_v4().to_string()`: 8-4-4-4-12 lowercase hex.
    let bytes = value.as_bytes();
    let shape_ok = bytes.len() == 36
        && bytes.get(8) == Some(&b'-')
        && bytes.get(13) == Some(&b'-')
        && bytes.get(18) == Some(&b'-')
        && bytes.get(23) == Some(&b'-')
        && bytes.iter().enumerate().all(|(index, byte)| {
            matches!(index, 8 | 13 | 18 | 23)
                || byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()
        });
    if shape_ok {
        Ok(())
    } else {
        Err(SessionRouteError::InvalidSessionInstanceId(
            value.to_string(),
        ))
    }
}
