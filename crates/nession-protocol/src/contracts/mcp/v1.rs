//! Extension-contributed MCP Tool capability contracts (`#3778`).
//!
//! An Agent advertises the Tools its Extensions contribute; the Server stores
//! and validates that manifest and routes an authorized call to the owning
//! Agent. The Tool's semantics stay with its Extension, and `nession-mcp` owns
//! the MCP protocol and the typed Tool contract (`#3264`, `#3735`).
//!
//! These are capability contracts, not provider implementations: they carry the
//! **exact** `inputSchema`/`outputSchema` a contributed Tool advertises, so the
//! same Tool name means the same contract in every hosting mode. Freshness is
//! the manifest version: a receiver that does not know the version refuses that
//! manifest rather than guessing.

use crate::kernel::hints::{DeprecationNotice, ProtocolHint};
use serde::{Deserialize, Serialize};

/// The manifest shape this build can validate.
pub const MCP_TOOL_MANIFEST_VERSION: u32 = 1;

/// How a contributed Tool may be routed when the caller names no Agent.
///
/// The default is [`Self::Agent`] — the pre-#4767 contract: every call names
/// exactly one `agent_id`, and a routing host forwards the whole call there.
/// The two resource modes are the owner's explicit statement that the same
/// Tool can answer for a resource whose owning Agent is not yet known:
///
/// * [`Self::ResourceSearch`] resolves one resource identity (a conversation
///   id or a session name) across a bounded set of Agents;
/// * [`Self::ResourceList`] merges bounded per-Agent pages into one stable,
///   source-scoped listing.
///
/// A routing host may only omit `agent_id` for these modes. The owning Agent
/// still validates the Tool's arguments and enforces its own access boundary;
/// the mode changes discovery/routing, never authorization.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum McpToolRouting {
    /// Exactly one explicitly named Agent; no fallback.
    #[default]
    Agent,
    /// One resource identity may be searched across Agents.
    ResourceSearch,
    /// A bounded merged listing across Agents.
    ResourceList,
}

/// One Extension-contributed MCP Tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpToolDescriptor {
    /// The exact MCP Tool name, unique across the whole advertised catalog.
    pub name: String,
    /// The Extension that owns this Tool's semantics.
    pub provider: String,
    /// What the Tool answers and which owner it belongs to.
    pub description: String,
    /// The Tool's typed argument schema, verbatim.
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    pub input_schema: serde_json::Value,
    /// The Tool's typed success-output schema, verbatim.
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    pub output_schema: serde_json::Value,
    /// How the Tool can be routed when the caller omits `agent_id` (#4767).
    ///
    /// Absent in a manifest written before #4767, which deserializes to
    /// [`McpToolRouting::Agent`] — an old Tool keeps requiring its explicit
    /// Agent and a host cannot invent a distributed mode for it.
    #[serde(default, skip_serializing_if = "McpToolRouting::is_agent")]
    pub routing: McpToolRouting,
    /// Optional structured deprecation metadata for compatibility-window
    /// aliases (`#5677`). Omitted when absent for wire compatibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecation: Option<DeprecationNotice>,
}

impl McpToolRouting {
    /// Whether this is the pre-#4767 per-Agent contract.
    ///
    /// Used only to keep the wire manifest byte-compatible for Tools that do
    /// not opt into distributed resource routing.
    pub fn is_agent(&self) -> bool {
        matches!(self, Self::Agent)
    }
}

/// Where a resource was addressed during a distributed read (#4767).
///
/// `resource_id` is the owning provider's own identity string (for Claude, the
/// conversation id or the Session name). It is never a filesystem path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpResourceLocation {
    /// The Agent that can answer for this resource.
    pub agent_id: String,
    /// The provider's resource identity.
    pub resource_id: String,
}

impl McpResourceLocation {
    /// One location.
    pub fn new(agent_id: impl Into<String>, resource_id: impl Into<String>) -> Self {
        Self {
            agent_id: agent_id.into(),
            resource_id: resource_id.into(),
        }
    }
}

/// One candidate Agent's coverage classification (#4825).
///
/// The typed row is authoritative; [`McpSearchCoverage::searched_agents`] and
/// [`McpSearchCoverage::unavailable_agents`] remain as the pre-#4825
/// projection for existing clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum McpAgentCoverageState {
    /// The owning Agent answered the resource query (`ready`, `pending`,
    /// `not_found`, `ambiguous`) or returned a valid listing page.
    Searched,
    /// The Agent is confirmed unable to serve this Tool for this query (a
    /// changed contract, an unadvertised/retired Tool or an unapproved owner).
    /// This is terminal until the Agent re-registers a compatible contract.
    Unsupported,
    /// The Agent is offline, timed out, or its capability contract was not
    /// validated. Retryable while the cursor remains valid.
    Unavailable,
    /// The Agent answered malformed or failed at the executor boundary.
    Error,
}

/// One per-Agent coverage row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpAgentCoverage {
    /// The candidate Agent.
    pub agent_id: String,
    /// What happened at this Agent.
    pub state: McpAgentCoverageState,
    /// A stable bounded reason (`tool_contract_incompatible`,
    /// `tool_not_advertised`, `manifest_unvalidated`, `offline`, `timeout`,
    /// `error`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// How complete a distributed search was (#4767, typed rows in #4825).
///
/// `complete` is false when any candidate Agent could not answer. A search
/// that found nothing while `complete` is false is **not** an authoritative
/// `not_found`: the missing Agents may hold the resource.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpSearchCoverage {
    /// Agents that answered this search.
    #[serde(default)]
    pub searched_agents: Vec<String>,
    /// Agents that could not answer (offline, timeout, unsupported, error).
    #[serde(default)]
    pub unavailable_agents: Vec<String>,
    /// Whether every candidate Agent answered.
    pub complete: bool,
    /// Typed per-Agent rows (#4825). Empty for a pre-#4825 peer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<McpAgentCoverage>,
}

impl McpSearchCoverage {
    /// Coverage over the Agents that answered and those that did not.
    pub fn new(searched: Vec<String>, unavailable: Vec<String>) -> Self {
        let complete = unavailable.is_empty();
        Self {
            searched_agents: searched,
            unavailable_agents: unavailable,
            complete,
            agents: Vec::new(),
        }
    }

    /// The same coverage with typed per-Agent rows.
    pub fn with_agents(mut self, agents: Vec<McpAgentCoverage>) -> Self {
        self.agents = agents;
        self
    }

    /// Coverage of a local, single-Agent read: the host answered for itself.
    pub fn local(agent_id: impl Into<String>) -> Self {
        Self {
            searched_agents: vec![agent_id.into()],
            unavailable_agents: Vec::new(),
            complete: true,
            agents: Vec::new(),
        }
    }
}

/// The standard state of one resource read (#4767).
///
/// The values are deliberately provider-neutral so a routing host can merge
/// replies without knowing a provider's semantic reply type. `Pending` is a
/// **current** resource whose content is not materialized yet; it is never a
/// reason to substitute an older resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum McpResourceReadState {
    /// The resource was found and its reply is complete for this page.
    Ready,
    /// The resource is not present at this Agent.
    NotFound,
    /// The resource identity is current but its content is not available yet.
    Pending,
    /// The Agent could not answer (unobservable roots/scope, or discovery
    /// unavailable). Distinct from `not_found`.
    Unavailable,
    /// More than one location answers this identity; the caller must choose.
    Ambiguous,
    /// The read failed.
    Error,
}

/// One row of a distributed resource listing (#4767).
///
/// The routing layer needs only the stable identity and ordering metadata; a
/// provider's display fields are carried verbatim. `agent_id` is always the
/// Agent that owns the row, so a caller can follow up with an explicit read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpResourceListItem {
    /// The Agent that owns this resource.
    pub agent_id: String,
    /// The provider's resource identity.
    pub resource_id: String,
    /// The cwd the resource recorded (display/filter metadata).
    #[serde(default)]
    pub cwd: String,
    /// Newest timestamp the resource carried, when it carried one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    /// Provider display title, when it wrote one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Provider preview, when it wrote one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

/// The product Skill one capability owner publishes (`#4579`).
///
/// This is an **announcement, not content**: the bundle's bytes stay with its
/// owner and never travel in a manifest. A receiver that can prove it holds the
/// exact same package — same owner identity, same owner version, same content
/// digest — may publish the Skill on that owner's behalf; one that cannot
/// advertises nothing for that root and says why. The fields are all derived
/// from the packaged bytes at the owner's catalog, so an Agent cannot advertise a
/// package that disagrees with what it serves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpSkillAnnouncement {
    /// The stable capability owner, identical to its Tool `provider` identity.
    pub owner_id: String,
    /// The owner build version that packaged the bytes.
    pub owner_version: String,
    /// The Skill root directory name, e.g. `nession-claude`.
    pub root_name: String,
    /// `sha256:<64 lowercase hex>` over every packaged path and byte.
    pub content_digest: String,
    /// The packaged file count, including `SKILL.md`.
    pub file_count: u32,
    /// The total packaged bytes.
    pub byte_size: u64,
}

/// What one Agent's Extensions contribute to the shared MCP endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpToolManifest {
    /// The manifest contract version the sender used.
    pub manifest_version: u32,
    /// Contributed Tools in composition order.
    pub tools: Vec<McpToolDescriptor>,
    /// Product Skills the same owners publish, in composition order.
    ///
    /// Absent from a manifest written before `#4579`, which deserializes to an
    /// empty list: an Agent with no Skill contribution still contributes its
    /// Tools exactly as before, and a Server that cannot prove a bundle publishes
    /// no Skill for it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<McpSkillAnnouncement>,
}

impl McpToolManifest {
    /// A version-1 manifest over the given Tools.
    pub fn new(tools: Vec<McpToolDescriptor>) -> Self {
        Self {
            manifest_version: MCP_TOOL_MANIFEST_VERSION,
            tools,
            skills: Vec::new(),
        }
    }

    /// A version-1 manifest over the given Tools and Skill announcements.
    pub fn with_skills(tools: Vec<McpToolDescriptor>, skills: Vec<McpSkillAnnouncement>) -> Self {
        Self {
            manifest_version: MCP_TOOL_MANIFEST_VERSION,
            tools,
            skills,
        }
    }

    /// Whether a receiver can validate this manifest.
    pub fn is_supported(&self) -> bool {
        self.manifest_version == MCP_TOOL_MANIFEST_VERSION
    }

    /// The Tool with this exact name, when the manifest advertises one.
    pub fn tool(&self, name: &str) -> Option<&McpToolDescriptor> {
        self.tools.iter().find(|tool| tool.name == name)
    }
}

/// `server.mcp.tools.list` request: read the Server's validated capability
/// manifest. Empty by construction.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpToolsListRequest {}

/// `server.mcp.tools.list` reply: the catalog the Server would advertise to an
/// MCP client, without liveness. A Tool stays listed while its owning Agent is
/// offline; execution answers the truth for the named target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpToolsListResponse {
    /// The validated merged manifest.
    pub manifest: McpToolManifest,
    /// Per-Agent target capability evidence (#4825).
    ///
    /// Carries every registered Agent's per-Tool compatibility state so a
    /// standalone or Agent-embedded routing host can classify candidates
    /// before a fan-out. A pre-#4825 Server omits it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<McpAgentCapability>,
    /// A fingerprint of the capability facts these rows describe (#4825).
    ///
    /// Excludes liveness and heartbeat state, so an ordinary offline/reconnect
    /// does not invalidate a listing cursor. A change means at least one
    /// Agent's manifest/contract facts changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_revision: Option<String>,
}

/// One Agent's validated capability state for the shared catalog (#4825).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpAgentCapability {
    /// The authenticated Agent identity.
    pub agent_id: String,
    /// Whether this Agent currently has a validated manifest.
    pub manifest_valid: bool,
    /// The Agent software version, when the registry knows it. Diagnostic only:
    /// compatibility is decided per Tool contract, never by this string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub software_version: Option<String>,
    /// One row per approved public Tool this Agent was evaluated against.
    #[serde(default)]
    pub tools: Vec<McpToolCapability>,
}

/// One Agent's state for one approved public Tool (#4825).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpToolCapability {
    /// The public Tool name.
    pub name: String,
    /// Whether this target can serve the canonical contract.
    pub state: McpToolCapabilityState,
    /// A stable bounded reason for a non-compatible state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The target's own contract fingerprint, when it advertised the Tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<String>,
}

/// How one target relates to the approved public Tool contract (#4825).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum McpToolCapabilityState {
    /// The target advertises the exact canonical semantic contract.
    Compatible,
    /// The target advertises the name with a changed contract.
    Incompatible,
    /// The target does not advertise the Tool.
    NotAdvertised,
    /// The name is retired by the owner catalog.
    Retired,
    /// The target claims the name under an owner not approved for it.
    Unapproved,
    /// The target's entry is malformed and was isolated.
    Invalid,
}

/// One authorized call of an Extension-contributed Tool.
///
/// `agent_id` is explicit and non-empty in every hosting mode, including
/// Agent-embedded: the Tool always acts on the named Agent and never on "the
/// host that happens to answer".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpToolCallPayload {
    /// The owning Agent the caller explicitly names.
    pub agent_id: String,
    /// The contributed Tool name.
    pub tool: String,
    /// The approved public contract the caller expects this target to serve
    /// (#4825).
    ///
    /// Optional and additive: a pre-#4825 peer ignores it, and a new target
    /// that receives it refuses a changed contract before executing. The
    /// Server's own manifest comparison remains authoritative for the route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<String>,
    /// The Tool's arguments, validated by its owner.
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    pub arguments: serde_json::Value,
}

/// Maximum number of additional native MCP content blocks carried by a single
/// relayed Tool reply (`#5521`).
pub const MAX_TOOL_CONTENT_BLOCKS: usize = 8;

/// Maximum byte length of one relayed text content block (`#5521`).
pub const MAX_TOOL_TEXT_CONTENT_BYTES: usize = 1024 * 1024;

/// Maximum decoded byte length of one relayed native image block (`#5521`).
///
/// Matches the 4 MiB Chrome screenshot budget so every valid screenshot passes
/// through the Agent -> Server -> MCP relay while oversized frames fail closed.
pub const MAX_TOOL_IMAGE_BYTES: usize = 4 * 1024 * 1024;

/// Maximum base64-encoded byte length of one relayed native image block
/// (`ceil(MAX_TOOL_IMAGE_BYTES / 3) * 4`).
pub const MAX_TOOL_IMAGE_BASE64_BYTES: usize = MAX_TOOL_IMAGE_BYTES.div_ceil(3) * 4;

/// Maximum combined encoded byte length across all relayed content blocks in
/// one Tool reply (`#5521`).
pub const MAX_TOOL_CONTENT_TOTAL_BYTES: usize =
    MAX_TOOL_IMAGE_BASE64_BYTES + MAX_TOOL_TEXT_CONTENT_BYTES;

/// Allowed raster image MIME types for relayed native MCP image blocks
/// (`#5521`). Active/scriptable formats such as `image/svg+xml` are refused.
pub const ALLOWED_TOOL_IMAGE_MIME_TYPES: &[&str] =
    &["image/png", "image/jpeg", "image/webp", "image/gif"];

/// One additional native MCP content block carried alongside a contributed
/// Tool's structured JSON reply (`#5521`).
///
/// Structured output stays in `McpToolCallReply::result` (projected as MCP
/// `structuredContent`); binary bytes such as screenshots travel here as
/// native MCP image blocks and never enter `structuredContent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum McpToolContentBlock {
    /// A text commentary block accompanying the structured reply.
    Text {
        /// UTF-8 text content.
        text: String,
    },
    /// A native MCP image content block, base64-encoded.
    Image {
        /// Base64-encoded image bytes (standard alphabet, no whitespace).
        data: String,
        /// Exact raster image MIME type from [`ALLOWED_TOOL_IMAGE_MIME_TYPES`].
        mime_type: String,
    },
}

/// Validate relayed [`McpToolContentBlock`] entries against the canonical
/// count, MIME type, base64 encoding and size bounds (`#5521`).
///
/// Enforced at every relay boundary (Agent emit, Server relay, standalone MCP
/// host decode) so invalid MIME types, corrupt base64 or oversized images fail
/// closed rather than traversing the relay.
pub fn validate_tool_content_blocks(blocks: &[McpToolContentBlock]) -> Result<(), String> {
    use base64::Engine as _;

    if blocks.len() > MAX_TOOL_CONTENT_BLOCKS {
        return Err(format!(
            "tool reply carries {} content blocks, above the {MAX_TOOL_CONTENT_BLOCKS} block limit",
            blocks.len()
        ));
    }
    let mut total_bytes: usize = 0;
    for (index, block) in blocks.iter().enumerate() {
        let block_bytes = match block {
            McpToolContentBlock::Text { text } => {
                if text.len() > MAX_TOOL_TEXT_CONTENT_BYTES {
                    return Err(format!(
                        "content block {index} text is {} bytes, above the {MAX_TOOL_TEXT_CONTENT_BYTES} byte limit",
                        text.len()
                    ));
                }
                text.len()
            }
            McpToolContentBlock::Image { data, mime_type } => {
                if !ALLOWED_TOOL_IMAGE_MIME_TYPES.contains(&mime_type.as_str()) {
                    return Err(format!(
                        "content block {index} has unsupported image mime_type `{mime_type}`"
                    ));
                }
                if data.is_empty() {
                    return Err(format!(
                        "content block {index} image data must not be empty"
                    ));
                }
                if data.len() > MAX_TOOL_IMAGE_BASE64_BYTES {
                    return Err(format!(
                        "content block {index} base64 image is {} bytes, above the {MAX_TOOL_IMAGE_BASE64_BYTES} byte limit",
                        data.len()
                    ));
                }
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|error| {
                        format!("content block {index} image data is not valid base64: {error}")
                    })?;
                if decoded.is_empty() {
                    return Err(format!(
                        "content block {index} decoded image must not be empty"
                    ));
                }
                if decoded.len() > MAX_TOOL_IMAGE_BYTES {
                    return Err(format!(
                        "content block {index} decoded image is {} bytes, above the {MAX_TOOL_IMAGE_BYTES} byte limit",
                        decoded.len()
                    ));
                }
                data.len()
            }
        };
        total_bytes = total_bytes.saturating_add(block_bytes);
        if total_bytes > MAX_TOOL_CONTENT_TOTAL_BYTES {
            return Err(format!(
                "tool reply content is {total_bytes} bytes, above the {MAX_TOOL_CONTENT_TOTAL_BYTES} byte total limit"
            ));
        }
    }
    Ok(())
}

/// The owner's answer to one contributed Tool call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpToolCallReply {
    /// Whether the Tool returned a success reply.
    pub success: bool,
    /// The Tool's structured success value, when `success`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "codegen", ts(type = "unknown"))]
    pub result: Option<serde_json::Value>,
    /// Additional native MCP content blocks (such as bounded PNG screenshots)
    /// returned alongside `result` when `success` (`#5521`).
    ///
    /// Optional and additive: omitted when empty so pre-#5521 peers stay
    /// wire-compatible, and never duplicated into `result` / `structuredContent`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<McpToolContentBlock>,
    /// A stable refusal, when not `success`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<McpToolCallError>,
    /// Non-business protocol envelope hints (e.g. deprecation, retirement,
    /// refresh guidance) carried strictly outside `result` (`#5677`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hints: Vec<ProtocolHint>,
}

impl McpToolCallReply {
    /// A successful Tool result.
    pub fn success(result: serde_json::Value) -> Self {
        Self::success_with_content(result, Vec::new())
    }

    /// A successful Tool result carrying additional native MCP content blocks.
    pub fn success_with_content(
        result: serde_json::Value,
        content: Vec<McpToolContentBlock>,
    ) -> Self {
        Self {
            success: true,
            result: Some(result),
            content,
            error: None,
            hints: Vec::new(),
        }
    }

    /// A refusal with a stable kind (`unavailable`, `not_found`, `timeout`,
    /// `invalid_argument`, `unsupported`, `backend`).
    pub fn failure(kind: impl Into<String>, message: impl Into<String>) -> Self {
        Self::failure_with_reason(kind, None::<String>, message)
    }

    /// A refusal with a stable kind and a bounded machine-readable reason.
    pub fn failure_with_reason(
        kind: impl Into<String>,
        reason: Option<impl Into<String>>,
        message: impl Into<String>,
    ) -> Self {
        Self::failure_with_error(McpToolCallError {
            kind: kind.into(),
            reason: reason.map(Into::into),
            message: message.into(),
            field: None,
            condition: None,
            retryable: None,
            remediation: None,
        })
    }

    /// A refusal carrying a full [`McpToolCallError`] including optional
    /// structured field-level diagnostics (`#5898`).
    pub fn failure_with_error(error: McpToolCallError) -> Self {
        Self {
            success: false,
            result: None,
            content: Vec::new(),
            error: Some(error),
            hints: Vec::new(),
        }
    }

    /// Attach non-business protocol envelope hints outside business `result`.
    pub fn with_hints(mut self, hints: Vec<ProtocolHint>) -> Self {
        self.hints.extend(hints);
        self
    }

    /// Attach a single non-business protocol envelope hint.
    pub fn with_hint(mut self, hint: ProtocolHint) -> Self {
        self.hints.push(hint);
        self
    }
}

/// A stable contributed-Tool refusal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpToolCallError {
    /// The refusal kind, matching the MCP Tool error vocabulary.
    pub kind: String,
    /// A stable bounded reason for an `unsupported` refusal (#4825), e.g.
    /// `tool_contract_incompatible` or `tool_not_advertised`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The owner's message; never contains a credential.
    pub message: String,
    /// Failing argument field name when refusal maps to a specific input (`#5898`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// Stable bounded refusal condition code (`#5898`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// Whether retrying after reconciliation may succeed (`#5898`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
    /// Actionable, secret-free remediation guidance (`#5898`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

/// One approved file of a product Skill package in transit (`#4768`).
///
/// The bytes are the owner's packaged bytes, base64-encoded so the JSON wire
/// carries them unchanged. `path` is already validated by the owner's packaging
/// site; the receiver validates it again before publishing anything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpSkillPackageFile {
    /// Path relative to the Skill root, e.g. `references/upgrade.md`.
    pub path: String,
    /// The exact packaged bytes, base64-encoded.
    pub content_base64: String,
}

/// The complete approved package one capability owner serves (`#4768`).
///
/// Identity and content travel together: a receiver must prove that these bytes
/// digest to `content_digest` and that identity/version match the announcement it
/// is satisfying, before it may publish the package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpSkillPackagePayload {
    /// The stable capability owner.
    pub owner_id: String,
    /// The Skill root directory name.
    pub root_name: String,
    /// The owner build version that packaged these bytes.
    pub owner_version: String,
    /// `sha256:<64 lowercase hex>` over every packaged path and byte.
    pub content_digest: String,
    /// Every packaged file, including `SKILL.md`.
    pub files: Vec<McpSkillPackageFile>,
}

/// `agent.mcp.skill.fetch`: ask one Agent for the exact package it announced.
///
/// The caller names the Agent explicitly, exactly like a contributed Tool call;
/// there is no fallback to "the Agent that happens to answer".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpSkillFetchPayload {
    /// The owning Agent the caller explicitly names.
    pub agent_id: String,
    /// The announced owner identity.
    pub owner_id: String,
    /// The announced Skill root.
    pub root_name: String,
    /// The announced owner version.
    pub owner_version: String,
    /// The announced content digest the reply must reproduce.
    pub content_digest: String,
}

/// `server.mcp.skill.get`: ask the Server for an exact package from its verified
/// store (`#4768`).
///
/// A standalone host uses this to publish the capabilities its Server already
/// validated, without a capability-crate dependency and without a source
/// checkout. The Server answers only with bytes it verified against this exact
/// identity, or refuses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpSkillGetPayload {
    /// The announced owner identity.
    pub owner_id: String,
    /// The announced Skill root.
    pub root_name: String,
    /// The announced owner version.
    pub owner_version: String,
    /// The announced content digest the reply must reproduce.
    pub content_digest: String,
}

/// The answer to a package fetch: the complete package, or a stable refusal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct McpSkillPackageReply {
    /// Whether the exact requested package is present in the reply.
    pub success: bool,
    /// The complete package, when `success`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<McpSkillPackagePayload>,
    /// A stable refusal, when not `success`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<McpToolCallError>,
}

impl McpSkillPackageReply {
    /// A reply carrying the exact requested package.
    pub fn delivered(package: McpSkillPackagePayload) -> Self {
        Self {
            success: true,
            package: Some(package),
            error: None,
        }
    }

    /// A refusal with a stable kind (`not_found`, `unavailable`,
    /// `invalid_argument`, `backend`).
    pub fn failure(kind: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            success: false,
            package: None,
            error: Some(McpToolCallError {
                kind: kind.into(),
                reason: None,
                message: message.into(),
                field: None,
                condition: None,
                retryable: None,
                remediation: None,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    #[test]
    fn mcp_tool_call_reply_omits_empty_content_and_deserializes_legacy_payloads() {
        let reply = McpToolCallReply::success(serde_json::json!({ "ok": true }));
        let serialized = serde_json::to_value(&reply).expect("serialize");
        assert!(
            serialized.get("content").is_none(),
            "empty content must be omitted for wire compatibility: {serialized}"
        );

        let legacy: McpToolCallReply = serde_json::from_value(
            serde_json::json!({ "success": true, "result": { "ok": true } }),
        )
        .expect("deserialize legacy reply");
        assert!(legacy.content.is_empty());
    }

    #[test]
    fn mcp_tool_call_reply_round_trips_native_image_content_without_touching_result() {
        let png = b"\x89PNG\r\n\x1a\nfake-png-bytes";
        let encoded = base64::engine::general_purpose::STANDARD.encode(png);
        let reply = McpToolCallReply::success_with_content(
            serde_json::json!({
                "outcome": "ok",
                "mime_type": "image/png",
                "byte_length": png.len(),
            }),
            vec![McpToolContentBlock::Image {
                data: encoded.clone(),
                mime_type: "image/png".to_string(),
            }],
        );
        let wire = serde_json::to_value(&reply).expect("serialize");
        assert!(wire["result"].get("image_b64").is_none());
        let decoded: McpToolCallReply = serde_json::from_value(wire).expect("deserialize");
        assert_eq!(decoded, reply);
        assert_eq!(
            decoded.content,
            vec![McpToolContentBlock::Image {
                data: encoded,
                mime_type: "image/png".to_string(),
            }]
        );
    }

    #[test]
    fn validate_tool_content_blocks_accepts_allowed_mimes_and_exact_size_boundary() {
        let max_image = vec![0u8; MAX_TOOL_IMAGE_BYTES];
        let encoded_max = base64::engine::general_purpose::STANDARD.encode(&max_image);
        assert_eq!(encoded_max.len(), MAX_TOOL_IMAGE_BASE64_BYTES);
        validate_tool_content_blocks(&[McpToolContentBlock::Image {
            data: encoded_max,
            mime_type: "image/png".to_string(),
        }])
        .expect("exact MAX_TOOL_IMAGE_BYTES image is valid");

        let tiny = base64::engine::general_purpose::STANDARD.encode(b"ok");
        for mime in ALLOWED_TOOL_IMAGE_MIME_TYPES {
            validate_tool_content_blocks(&[McpToolContentBlock::Image {
                data: tiny.clone(),
                mime_type: (*mime).to_string(),
            }])
            .unwrap_or_else(|e| panic!("expected {mime} to be accepted, got {e}"));
        }
    }

    #[test]
    fn validate_tool_content_blocks_rejects_disallowed_mime_invalid_base64_and_oversized_images() {
        let tiny = base64::engine::general_purpose::STANDARD.encode(b"ok");
        for bad_mime in [
            "",
            "image/svg+xml",
            "text/html",
            "application/octet-stream",
            "IMAGE/PNG",
            "image/png; charset=utf-8",
        ] {
            let err = validate_tool_content_blocks(&[McpToolContentBlock::Image {
                data: tiny.clone(),
                mime_type: bad_mime.to_string(),
            }])
            .expect_err("disallowed MIME must be rejected");
            assert!(err.contains("mime_type"), "{bad_mime}: {err}");
        }

        assert!(validate_tool_content_blocks(&[McpToolContentBlock::Image {
            data: String::new(),
            mime_type: "image/png".to_string(),
        }])
        .is_err());

        assert!(validate_tool_content_blocks(&[McpToolContentBlock::Image {
            data: "not-valid-base64!!!".to_string(),
            mime_type: "image/png".to_string(),
        }])
        .is_err());

        let over_image = vec![0u8; MAX_TOOL_IMAGE_BYTES + 1];
        let encoded_over = base64::engine::general_purpose::STANDARD.encode(&over_image);
        assert!(validate_tool_content_blocks(&[McpToolContentBlock::Image {
            data: encoded_over,
            mime_type: "image/png".to_string(),
        }])
        .is_err());

        let too_many = (0..=MAX_TOOL_CONTENT_BLOCKS)
            .map(|i| McpToolContentBlock::Text {
                text: format!("block-{i}"),
            })
            .collect::<Vec<_>>();
        assert!(validate_tool_content_blocks(&too_many).is_err());

        assert!(validate_tool_content_blocks(&[McpToolContentBlock::Text {
            text: "a".repeat(MAX_TOOL_TEXT_CONTENT_BYTES + 1),
        }])
        .is_err());
    }

    #[test]
    fn mcp_tool_call_reply_omits_empty_hints_and_keeps_hints_outside_result() {
        use crate::kernel::hints::ProtocolHintKind;

        let plain = McpToolCallReply::success(serde_json::json!({ "ok": true }));
        let plain_wire = serde_json::to_value(&plain).expect("serialize");
        assert!(plain_wire.get("hints").is_none());

        let legacy: McpToolCallReply = serde_json::from_value(
            serde_json::json!({ "success": true, "result": { "ok": true } }),
        )
        .expect("deserialize legacy reply");
        assert!(legacy.hints.is_empty());

        let hint = ProtocolHint {
            kind: ProtocolHintKind::Deprecation,
            code: "tool_deprecated".to_string(),
            subject: "nession_server_project_session_create".to_string(),
            replacement: Some("nession_session_create".to_string()),
            since: "1.6.0".to_string(),
            removal_version: Some("1.8.0".to_string()),
            action: "refresh_tools_and_migrate".to_string(),
            message: "Use nession_session_create.".to_string(),
            security_exception: None,
        };
        let reply =
            McpToolCallReply::success(serde_json::json!({ "ok": true })).with_hint(hint.clone());
        let wire = serde_json::to_value(&reply).expect("serialize");
        assert!(wire["result"].get("hints").is_none());
        assert_eq!(wire["hints"][0]["code"], "tool_deprecated");
        assert_eq!(wire["hints"][0]["replacement"], "nession_session_create");
        let round_trip: McpToolCallReply = serde_json::from_value(wire).expect("deserialize");
        assert_eq!(round_trip.hints, vec![hint]);
    }

    #[test]
    fn mcp_tool_descriptor_omits_absent_deprecation_and_round_trips_present() {
        let base = McpToolDescriptor {
            name: "sample_tool".to_string(),
            provider: "sample".to_string(),
            description: "sample".to_string(),
            input_schema: serde_json::json!({ "type": "object" }),
            output_schema: serde_json::json!({ "type": "object" }),
            routing: McpToolRouting::Agent,
            deprecation: None,
        };
        let bare = serde_json::to_value(&base).expect("serialize");
        assert!(bare.get("deprecation").is_none());

        let legacy: McpToolDescriptor = serde_json::from_value(bare).expect("deserialize");
        assert!(legacy.deprecation.is_none());

        let notice = DeprecationNotice {
            deprecated: true,
            replacement: Some("sample_tool_v2".to_string()),
            since: "1.6.0".to_string(),
            removal_version: "1.8.0".to_string(),
            action: "refresh_tools_and_migrate".to_string(),
            message: "Use sample_tool_v2.".to_string(),
            security_exception: None,
        };
        let mut with_notice = base;
        with_notice.deprecation = Some(notice.clone());
        let wire = serde_json::to_value(&with_notice).expect("serialize");
        assert_eq!(wire["deprecation"]["deprecated"], true);
        let round_trip: McpToolDescriptor = serde_json::from_value(wire).expect("deserialize");
        assert_eq!(round_trip.deprecation, Some(notice));
    }

    #[test]
    fn mcp_tool_call_error_omits_absent_diagnostics_and_round_trips_present() {
        let base = McpToolCallReply::failure_with_reason(
            "invalid_argument",
            Some("prompt_empty"),
            "Field `prompt` must be a non-empty string.",
        );
        let bare = serde_json::to_value(&base).expect("serialize");
        let bare_err = bare["error"].as_object().expect("error object");
        assert!(bare_err.get("field").is_none());
        assert!(bare_err.get("condition").is_none());
        assert!(bare_err.get("retryable").is_none());
        assert!(bare_err.get("remediation").is_none());

        let legacy: McpToolCallReply = serde_json::from_value(serde_json::json!({
            "success": false,
            "error": {
                "kind": "invalid_argument",
                "reason": "invalid_argument",
                "message": "legacy error"
            }
        }))
        .expect("deserialize legacy");
        let legacy_err = legacy.error.expect("error");
        assert!(legacy_err.field.is_none());
        assert!(legacy_err.condition.is_none());
        assert!(legacy_err.retryable.is_none());
        assert!(legacy_err.remediation.is_none());

        let full = McpToolCallReply::failure_with_error(McpToolCallError {
            kind: "invalid_argument".to_string(),
            reason: Some("prompt_disallowed_control_char".to_string()),
            message: "Field `prompt` contains disallowed control character U+001B.".to_string(),
            field: Some("prompt".to_string()),
            condition: Some("disallowed_control_char".to_string()),
            retryable: Some(false),
            remediation: Some(
                "Remove ESC and use printable UTF-8 with \\n, \\r\\n, or \\t.".to_string(),
            ),
        });
        let wire = serde_json::to_value(&full).expect("serialize");
        assert_eq!(wire["error"]["field"], "prompt");
        assert_eq!(wire["error"]["condition"], "disallowed_control_char");
        assert_eq!(wire["error"]["retryable"], false);
        assert!(wire["error"]["remediation"].is_string());
        let decoded: McpToolCallReply = serde_json::from_value(wire).expect("deserialize");
        assert_eq!(decoded, full);
    }

    #[test]
    fn mcp_tool_call_error_round_trips_enter_refusal_diagnostics_without_field_or_condition() {
        for (kind, reason, retryable, remediation) in [
            (
                "unavailable",
                "executable_not_found_in_session_path",
                false,
                "Install `agy` into the Session tmux inherited PATH (note: interactive shell PATH is not inherited; Agent daemon PATH/HOME is never used).",
            ),
            (
                "timeout",
                "acp_handshake_timeout",
                true,
                "The `agy acp --stdio` handshake timed out; verify host load and retry.",
            ),
        ] {
            let reply = McpToolCallReply::failure_with_error(McpToolCallError {
                kind: kind.to_string(),
                reason: Some(reason.to_string()),
                message: format!("refused: {reason}"),
                field: None,
                condition: None,
                retryable: Some(retryable),
                remediation: Some(remediation.to_string()),
            });
            let wire = serde_json::to_value(&reply).expect("serialize");
            let err_obj = wire["error"].as_object().expect("error object");
            assert!(err_obj.get("field").is_none());
            assert!(err_obj.get("condition").is_none());
            assert_eq!(err_obj["kind"], kind);
            assert_eq!(err_obj["reason"], reason);
            assert_eq!(err_obj["retryable"], retryable);
            assert_eq!(err_obj["remediation"], remediation);
            let decoded: McpToolCallReply = serde_json::from_value(wire).expect("deserialize");
            assert_eq!(decoded, reply);
        }
    }
}
