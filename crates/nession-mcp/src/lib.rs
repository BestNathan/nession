//! Nession's shared MCP access layer (`#3264`).
//!
//! MCP exposes **business capabilities to AI**, not a 1:1 projection of
//! Protocol endpoints. Each Tool's semantic owner is the owner of the
//! authoritative state or action, independent of where the endpoint runs:
//!
//! * `nession_server_list_agents` answers from the Server's Agent registry.
//! * `nession_server_project_*` tools read the Server's Project declarations
//!   and use its Project-context Session create/list views; the Agent remains
//!   the owner of the Session runtime.
//! * `nession_agent_*` tools act on one **explicitly named** Agent node and
//!   never fall back to the host MCP happens to run on.
//!
//! A Project adds only an optional durable `project_id` to Session
//! projection; there is no second Session type, registry or creation-source
//! flag.
//!
//! ## Flat Tools, one owner each
//!
//! Every Tool is one file under [`tools`], named exactly like the MCP Tool.
//! The baseline list in [`tools::baseline_handlers`] registers them explicitly
//! with a single [`registry::ToolRegistry`]; there is no central `match name`
//! dispatch. [`tool::ToolHandler`] owns the name, description, typed
//! arguments, schema and execution; the [service](service) owns lifecycle,
//! transport, authentication, concurrency and deadlines.
//!
//! ## Extension contributions (`#3778`)
//!
//! An Extension may contribute Tools through an explicit
//! [`provider::McpToolProvider`]. [`catalog::McpCatalog`] composes the
//! baseline Tools and those contributions into one immutable generation and
//! atomically swaps generations only on an explicit host reconfiguration.
//! Providers are never enumerated by `tools/list` or `tools/call`, a rejected
//! update keeps the previous generation, and this crate never depends on a
//! host crate or a concrete provider.
//!
//! ## Three hosts, one contract
//!
//! ## Product Skills (`#4579`)
//!
//! Tools are operational interfaces; a **Skill is a capability's cognitive entry
//! point**. The endpoint publishes one product Skill per capability owner — the
//! core `nession` bundle from [`skill_assets`], plus at most one per registered
//! capability Extension — and their references on demand. [`skills`] owns the
//! package contract, its fail-closed validation and the SEP-2640 wire shapes;
//! [`provider::McpToolProvider::skill`] is the only registration seam, so a Skill
//! can never be registered apart from the owner that serves its Tools.
//!
//! This is *product* knowledge for an external AI. It is not the repository's
//! development instruction assets (`.claude/skills`, `.agents/skills`) and not the
//! Agent runtime's own Skills; none of those are published here.
//!
//! ## Three hosts, one contract
//!
//! [`ClusterBackend`] and [`NodeBackend`] are the only semantic seams. The
//! catalog, the Skills it publishes, the schemas, validation, result shape, error
//! mapping and protocol behavior are defined once here and are identical in every
//! hosting mode:
//!
//! | Mode | Cluster backend | Node backend |
//! |---|---|---|
//! | Standalone | [`remote::RemoteClusterBackend`] | Server-routed (or an explicit direct Agent) |
//! | `nession-agent` | Server client (or unavailable) | the Agent's local services |
//! | `nession-server` | the Server's registry and Project store | the Server's canonical Agent routing |
//!
//! ## Protocol
//!
//! The service is dual-era: `2026-07-28` requests are stateless and carry
//! their version, client identity and capabilities per request, while
//! `2025-03-26` clients keep the `initialize`/`Mcp-Session-Id` lifecycle. The
//! wire grammar and header validation come from the official `rmcp` SDK.
//!
//! Embedded hosts mount [`McpService::handle`] as an explicit route on their
//! Axum router; the host's HTTP stack has already parsed the request, so no
//! head is replayed. The standalone binary owns its own listener and uses
//! [`http::sniff`] plus [`McpService::serve`] there.

mod annotations;
mod apps;
pub mod auth;
pub mod backend;
pub mod canonical;
pub mod catalog;
pub mod contract_metadata;
pub mod distributed;
pub mod error;
pub mod http;
pub mod lifecycle;
pub mod oauth;
pub mod pending_mutation;
pub mod protocol;
pub mod provider;
pub mod registry;
pub mod schema_normalize;
pub mod service;
pub mod skill_assets;
pub mod skills;
pub mod tool;
pub mod tools;

#[cfg(feature = "remote")]
pub mod remote;

#[cfg(feature = "remote")]
pub mod standalone;

pub use backend::{
    ClusterBackend, McpCapabilitySnapshot, NodeBackend, UnavailableClusterBackend,
    UnavailableNodeBackend,
};
pub use canonical::{
    capability_revision, contract_fingerprint, is_compatible, validate_descriptor,
    validate_instance, CanonicalError, CanonicalOwnerCatalog, CanonicalTool, OwnerContractSet,
    OwnerContractsDocument, OWNER_CONTRACTS_SCHEMA_VERSION,
};
pub use catalog::{CatalogError, CatalogSnapshot, McpCatalog};
pub use error::{ToolError, ToolErrorKind};
pub use provider::{
    McpToolContribution, McpToolProvider, RoutedTool, SkillBundleProvider, ToolProviderError,
};
pub use registry::{RegistryError, ToolRegistry};
pub use service::{McpService, ServiceConfig, ServiceConfigError};
pub use skills::{
    McpSkillCatalog, McpSkillContribution, McpSkillEntry, McpSkillExclusion, McpSkillFile,
    McpSkillPackage, SkillPackageError, MAX_SKILL_BYTES, MAX_SKILL_FILES,
};
pub use tool::{ToolContext, ToolHandler};
