//! The Server's validated Extension-contributed MCP Tool catalog (`#3778`).
//!
//! The Server owns **discovery and routing** for contributions, not their
//! semantics. Each Agent advertises a typed manifest on registration; this
//! module validates it, keeps the last valid set per Agent, and merges the
//! compatible Tools into the one catalog the Server's MCP endpoint advertises.
//! A call names `agent_id` explicitly and is brokered to exactly that Agent
//! over the canonical `agent.mcp.tool.call` unit.
//!
//! Validation is fail-closed:
//!
//! * an unsupported manifest version is refused;
//! * a name claimed with a different contract by two Agents is refused;
//! * a Tool without a required `agent_id` argument cannot be routed and is
//!   refused by the shared catalog;
//! * a refused update leaves the previous valid generation exactly in place.
//!
//! An Agent going offline does not remove its Tools: `tools/list` keeps
//! advertising the capability and `tools/call` answers the truth for the named
//! Agent. Removal is explicit (Agent deletion or a registration with no
//! manifest), never inferred from a transient disconnect.
//!
//! ## Product Skills announced by a capability (`#4579`)
//!
//! A manifest may also announce that one of its owners publishes a product Skill.
//! The Server **never receives the bundle bytes** — an announcement carries only
//! the owner identity, version, digest, file count and size. So the Server
//! publishes a capability Skill only when it holds a source-pinned package that
//! proves to be the exact same bytes: same `owner_id`, same `owner_version`, same
//! `content_digest`. Matching on the digest is what lets the Server publish a
//! bundle it did not build without ever assuming a remote version equals a local
//! one.
//!
//! An announcement the Server cannot prove is not an error: the capability's Tools
//! stay routed and the core `nession` Skill stays published, and the refusal is
//! logged with the root, owner, version and both digests. Nothing is served as a
//! stale substitute.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use nession_mcp::provider::{McpToolContribution, McpToolProvider, ToolProviderError};
use nession_mcp::skills::{McpSkillContribution, SkillPackageError};
use nession_mcp::{CatalogError, McpCatalog, ToolError, ToolErrorKind};
use nession_protocol::contracts::mcp::v1::{
    McpSkillAnnouncement, McpToolCallReply, McpToolDescriptor, McpToolManifest,
};
use serde_json::{Map, Value};
use tokio::time::timeout;
use tracing::{info, warn};

use crate::registry::{AgentRegistry, AgentStatus};
use crate::server::command_broker::CommandBroker;

/// How long the Server waits for the owning Agent to answer one contribution
/// call. The MCP service applies its own outer deadline; this one must be at
/// least as generous so a slow owner is reported by its own lane, not raced.
const AGENT_TOOL_CALL_TIMEOUT: Duration = Duration::from_secs(35);

/// Why an advertised manifest was refused.
#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    /// The Agent used a manifest contract version this Server cannot validate.
    #[error("MCP Tool manifest version {0} is not supported by this Server")]
    UnsupportedVersion(u32),
    /// Two Agents advertise one Tool name with different contracts.
    #[error(
        "MCP Tool `{name}` is advertised with different contracts by Agent `{agent}` and Agent \
         `{other}`; one Tool name must mean one contract across the fleet"
    )]
    Conflict {
        /// The contested Tool name.
        name: String,
        /// The Agent whose manifest was being installed.
        agent: String,
        /// The Agent already advertising a different contract.
        other: String,
    },
    /// Two Agents announce one Skill root with different packages (`#4579`).
    #[error(
        "product Skill `{root}` is announced with different packages by Agent `{agent}` and Agent \
         `{other}`; one Skill root must mean one package across the fleet"
    )]
    SkillConflict {
        /// The contested Skill root.
        root: String,
        /// The Agent whose manifest was being installed.
        agent: String,
        /// The Agent already advertising a different package.
        other: String,
    },
    /// The composed catalog rejected the candidate.
    #[error(transparent)]
    Catalog(#[from] CatalogError),
}

/// The Server's one owner of contribution manifests and their advertised
/// catalog.
pub struct ExtensionToolCatalog {
    agent_registry: Arc<AgentRegistry>,
    broker: Arc<CommandBroker>,
    catalog: Arc<McpCatalog>,
    manifests: RwLock<BTreeMap<String, McpToolManifest>>,
    /// The product Skill bundles this Server build carries, each with the digest
    /// of the exact bytes it contains (`#4579`). Validated once, at construction.
    skill_sources: Vec<ProvenSkillSource>,
    /// Serializes explicit updates so a candidate is built, validated and
    /// swapped as one transition.
    update: Mutex<()>,
    /// The mounted MCP endpoint's list-change announcer, installed by
    /// `server::mcp::build` after the service exists (`#3778` P2). A
    /// successful explicit reconfigure calls it; nothing else does.
    notifier: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl ExtensionToolCatalog {
    /// A catalog with no contributions and the baseline MCP Tools.
    pub fn new(
        agent_registry: Arc<AgentRegistry>,
        broker: Arc<CommandBroker>,
    ) -> Result<Self, CatalogError> {
        Self::with_skill_sources(agent_registry, broker, Vec::new())
    }

    /// A catalog that may also publish these source-pinned capability Skills.
    ///
    /// Each bundle is validated here, once, at construction: a Server cannot boot
    /// with a bundle it would later refuse to serve.
    pub fn with_skill_sources(
        agent_registry: Arc<AgentRegistry>,
        broker: Arc<CommandBroker>,
        skill_sources: Vec<McpSkillContribution>,
    ) -> Result<Self, CatalogError> {
        // Validate once, at construction: a Server must never boot holding a
        // bundle it would later refuse to advertise.
        let skill_sources: Vec<ProvenSkillSource> = skill_sources
            .into_iter()
            .map(|contribution| {
                let digest = contribution
                    .validate()
                    .map(|package| package.content_digest())
                    .map_err(|source_error| CatalogError::SkillProvider {
                        provider: contribution.owner_id.clone(),
                        source: source_error,
                    })?;
                Ok(ProvenSkillSource {
                    contribution,
                    digest,
                })
            })
            .collect::<Result<_, CatalogError>>()?;
        Ok(Self {
            agent_registry,
            broker,
            catalog: Arc::new(McpCatalog::baseline()?),
            manifests: RwLock::new(BTreeMap::new()),
            skill_sources,
            update: Mutex::new(()),
            notifier: Mutex::new(None),
        })
    }

    /// Install the mounted endpoint's list-change announcer.
    ///
    /// Called once by `server::mcp::build` after both the catalog and the
    /// service exist. A later explicit manifest install/removal calls it so
    /// connected legacy sessions receive `notifications/tools/list_changed`.
    pub fn set_change_notifier(&self, notifier: Arc<dyn Fn() + Send + Sync>) {
        let mut installed = match self.notifier.lock() {
            Ok(installed) => installed,
            Err(poisoned) => poisoned.into_inner(),
        };
        *installed = Some(notifier);
    }

    /// The catalog the Server's MCP endpoint advertises.
    pub fn catalog(&self) -> Arc<McpCatalog> {
        Arc::clone(&self.catalog)
    }

    /// The merged, validated manifest every MCP facing host must reproduce.
    pub fn manifest(&self) -> McpToolManifest {
        self.catalog.manifest()
    }

    /// Install (`Some`) or clear (`None`) one Agent's advertised manifest.
    ///
    /// Validation and the catalog swap happen before the new manifest set is
    /// stored, so a refusal leaves both the live catalog and the stored set
    /// exactly as they were.
    pub fn set_manifest(
        &self,
        agent_id: &str,
        manifest: Option<McpToolManifest>,
    ) -> Result<(), ManifestError> {
        let _update = match self.update.lock() {
            Ok(update) => update,
            Err(poisoned) => poisoned.into_inner(),
        };
        let mut candidate = match self.manifests.read() {
            Ok(manifests) => manifests.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        let current = candidate.clone();
        match manifest {
            Some(manifest) => {
                if !manifest.is_supported() {
                    return Err(ManifestError::UnsupportedVersion(manifest.manifest_version));
                }
                candidate.insert(agent_id.to_string(), manifest);
            }
            None => {
                candidate.remove(agent_id);
            }
        }
        // A reconnect that advertises the same manifest is not a catalog
        // event: the generation and its revision stay put.
        if candidate == current {
            return Ok(());
        }
        validate_candidate(&candidate, agent_id)?;
        // Announcements alone never become a published Skill. A root is added to
        // this generation only when a bundled package proves byte-identical to
        // what an Agent advertised; anything else is reported and skipped.
        let mut providers: Vec<Arc<dyn McpToolProvider>> = vec![Arc::new(CandidateProvider {
            manifests: candidate.clone(),
        })];
        providers.extend(self.provable_skill_providers(&candidate));
        self.catalog
            .reconfigure(&providers)
            .map_err(ManifestError::Catalog)?;
        match self.manifests.write() {
            Ok(mut manifests) => *manifests = candidate,
            Err(poisoned) => *poisoned.into_inner() = candidate,
        }
        // Announce the new generation only after it is both advertised and
        // stored. This is an explicit manifest update — never a Session or
        // Extension runtime-state change.
        let notify = match self.notifier.lock() {
            Ok(notifier) => notifier.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        if let Some(notify) = notify {
            notify();
        }
        Ok(())
    }

    /// Route one contributed call to the Agent the caller named.
    pub async fn call(
        &self,
        agent_id: &str,
        tool: &str,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        let manifest = match self.manifests.read() {
            Ok(manifests) => manifests.get(agent_id).cloned(),
            Err(poisoned) => poisoned.into_inner().get(agent_id).cloned(),
        };
        let Some(manifest) = manifest else {
            return Err(ToolError::not_found(format!(
                "Agent '{agent_id}' advertises no validated MCP Tool manifest"
            )));
        };
        if manifest.tool(tool).is_none() {
            return Err(ToolError::not_found(format!(
                "Agent '{agent_id}' does not advertise contributed Tool `{tool}`"
            )));
        }
        match self.agent_registry.get(agent_id).await {
            Some(agent) if agent.status == AgentStatus::Online => {}
            Some(agent) => {
                return Err(ToolError::unavailable(format!(
                    "Agent '{agent_id}' is {}",
                    agent_status(&agent.status)
                )))
            }
            None => {
                return Err(ToolError::not_found(format!(
                    "Agent '{agent_id}' is not in the registry"
                )))
            }
        }

        let request_id = uuid::Uuid::new_v4().to_string();
        let payload = serde_json::json!({
            "request_id": request_id,
            "agent_id": agent_id,
            "tool": tool,
            "arguments": Value::Object(arguments),
        });
        let receiver = self
            .broker
            .send_command(agent_id, "agent.mcp.tool.call", &request_id, payload)
            .await;
        let response = match timeout(AGENT_TOOL_CALL_TIMEOUT, receiver).await {
            Ok(Ok(response)) => response,
            Ok(Err(_)) => {
                return Err(ToolError::unavailable(format!(
                    "Agent '{agent_id}' disconnected before answering"
                )))
            }
            Err(_) => {
                // Same terminal outcome as the other command callers: the
                // caller's deadline removes the entry so a late reply cannot
                // resolve a request nobody is waiting for (#4434, SC-03).
                self.broker.expire_pending(agent_id, &request_id).await;
                return Err(ToolError::timeout(format!(
                    "Agent '{agent_id}' did not answer `{tool}` in time. The call may already have \
                     started or completed; inspect the target's state before retrying"
                )));
            }
        };
        let reply: McpToolCallReply = serde_json::from_value(response).map_err(|error| {
            ToolError::backend(format!(
                "Agent '{agent_id}' answered `{tool}` outside its typed contract: {error}"
            ))
        })?;
        if reply.success {
            return reply.result.ok_or_else(|| {
                ToolError::backend(format!(
                    "Agent '{agent_id}' reported success for `{tool}` without a result"
                ))
            });
        }
        let error =
            reply
                .error
                .unwrap_or_else(|| nession_protocol::contracts::mcp::v1::McpToolCallError {
                    kind: "backend".to_string(),
                    message: "the owning Agent refused the call without a reason".to_string(),
                });
        Err(ToolError::new(
            ToolErrorKind::from_wire(&error.kind),
            error.message,
        ))
    }
}

fn agent_status(status: &AgentStatus) -> &'static str {
    match status {
        AgentStatus::Online => "online",
        AgentStatus::Offline => "offline",
        AgentStatus::Degraded => "degraded",
    }
}

impl ExtensionToolCatalog {
    /// The providers for every announced Skill this build can prove, plus the
    /// explicit record of the ones it cannot (`#4579`).
    ///
    /// Proof is byte equality on all four keys: root name, owner identity, owner
    /// version and content digest. An announcement whose bundle this Server does not carry is
    /// left out of the generation — the capability keeps its routed Tools and the
    /// core Skill keeps working — and a mismatch is logged rather than papered over
    /// with a package that is merely similar.
    fn provable_skill_providers(
        &self,
        candidate: &BTreeMap<String, McpToolManifest>,
    ) -> Vec<Arc<dyn McpToolProvider>> {
        let mut announced: BTreeMap<String, Vec<(&str, &McpSkillAnnouncement)>> = BTreeMap::new();
        for (agent, manifest) in candidate {
            for skill in &manifest.skills {
                announced
                    .entry(skill.root_name.clone())
                    .or_default()
                    .push((agent.as_str(), skill));
            }
        }
        let mut providers: Vec<Arc<dyn McpToolProvider>> = Vec::new();
        for (root, claims) in announced {
            let proven: Vec<&ProvenSkillSource> = claims
                .iter()
                .filter_map(|(_, claim)| self.provable_source(claim))
                .collect();
            let Some((_, first)) = claims.first() else {
                continue;
            };
            if proven.is_empty() {
                warn!(
                    skill_root = %root,
                    owner_id = %first.owner_id,
                    owner_version = %first.owner_version,
                    advertised_digest = %first.content_digest,
                    agents = ?claims.iter().map(|(agent, _)| *agent).collect::<Vec<_>>(),
                    "MCP advertised no publishable Skill: this Server holds no package proving these bytes"
                );
                continue;
            }
            // Several Agents may advertise one root. Only a package proven
            // identical by every advertising Agent is safe to publish once;
            // `compose` is what refuses a genuinely conflicting pair.
            for source in &proven {
                providers.push(Arc::new(StaticSkillProvider::new(
                    source.contribution.clone(),
                )));
            }
            info!(
                skill_root = %root,
                owners = ?proven
                    .iter()
                    .map(|source| source.contribution.owner_id.clone())
                    .collect::<Vec<_>>(),
                agents = claims.len(),
                "MCP published a capability product Skill from a proven source-pinned package"
            );
        }
        providers
    }

    /// The bundled package that proves an announcement, if any.
    ///
    /// All four keys must agree. A bundle that differs only in its bytes is still
    /// a different package, so it is not a substitute for the one advertised.
    fn provable_source(&self, claim: &McpSkillAnnouncement) -> Option<&ProvenSkillSource> {
        self.skill_sources.iter().find(|source| {
            source.contribution.root_name == claim.root_name
                && source.contribution.owner_id == claim.owner_id
                && source.contribution.owner_version == claim.owner_version
                && source.digest == claim.content_digest
        })
    }
}

/// One product Skill bundle this Server build carries, with the digest of its
/// exact bytes (`#4579`).
struct ProvenSkillSource {
    contribution: McpSkillContribution,
    digest: String,
}

/// A host-local product Skill bundle published for its proven owner (`#4579`).
///
/// It contributes no Tools: the routed descriptors already came from the manifest.
/// Its whole job is to carry one immutable bundle through the shared catalog seam,
/// bound to the owner identity that advertised it.
struct StaticSkillProvider {
    contribution: McpSkillContribution,
}

impl StaticSkillProvider {
    fn new(contribution: McpSkillContribution) -> Self {
        Self { contribution }
    }
}

impl McpToolProvider for StaticSkillProvider {
    fn provider_name(&self) -> &str {
        &self.contribution.owner_id
    }

    fn tools(&self) -> Result<Vec<Arc<dyn nession_mcp::ToolHandler>>, ToolProviderError> {
        Ok(Vec::new())
    }

    fn skill(&self) -> Result<Option<McpSkillContribution>, SkillPackageError> {
        Ok(Some(self.contribution.clone()))
    }
}

/// Reject a name whose contract differs from another Agent's, and a Skill root
/// announced with a different package (`#4579`).
fn validate_candidate(
    candidate: &BTreeMap<String, McpToolManifest>,
    installing: &str,
) -> Result<(), ManifestError> {
    let mut seen: BTreeMap<String, (String, McpToolDescriptor)> = BTreeMap::new();
    let mut roots: BTreeMap<String, (String, McpSkillAnnouncement)> = BTreeMap::new();
    for (agent, manifest) in candidate {
        for tool in &manifest.tools {
            if let Some((other, existing)) = seen.get(&tool.name) {
                if *existing != *tool {
                    return Err(ManifestError::Conflict {
                        name: tool.name.clone(),
                        agent: installing.to_string(),
                        other: other.clone(),
                    });
                }
            } else {
                seen.insert(tool.name.clone(), (agent.clone(), tool.clone()));
            }
        }
        for skill in &manifest.skills {
            if let Some((other, existing)) = roots.get(&skill.root_name) {
                if *existing != *skill {
                    return Err(ManifestError::SkillConflict {
                        root: skill.root_name.clone(),
                        agent: installing.to_string(),
                        other: other.clone(),
                    });
                }
            } else {
                roots.insert(skill.root_name.clone(), (agent.clone(), skill.clone()));
            }
        }
    }
    Ok(())
}

/// The candidate generation's provider: one routed Tool per unique name.
struct CandidateProvider {
    manifests: BTreeMap<String, McpToolManifest>,
}

impl McpToolProvider for CandidateProvider {
    fn provider_name(&self) -> &str {
        "server-extension-manifests"
    }

    fn tools(&self) -> Result<Vec<Arc<dyn nession_mcp::ToolHandler>>, ToolProviderError> {
        Ok(self
            .contributions()?
            .into_iter()
            .map(|contribution| contribution.handler)
            .collect())
    }

    fn contributions(&self) -> Result<Vec<McpToolContribution>, ToolProviderError> {
        let mut unique: BTreeMap<String, McpToolDescriptor> = BTreeMap::new();
        for manifest in self.manifests.values() {
            for tool in &manifest.tools {
                match unique.get(&tool.name) {
                    Some(existing) if existing != tool => {
                        return Err(ToolProviderError::new(format!(
                            "Tool `{}` has conflicting contracts across Agents",
                            tool.name
                        )))
                    }
                    Some(_) => {}
                    None => {
                        unique.insert(tool.name.clone(), tool.clone());
                    }
                }
            }
        }
        Ok(unique
            .into_values()
            .map(McpToolContribution::routed)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nession_mcp::skills::McpSkillFile;
    use serde_json::json;

    fn descriptor(name: &str, provider: &str, description: &str) -> McpToolDescriptor {
        McpToolDescriptor {
            name: name.to_string(),
            provider: provider.to_string(),
            description: description.to_string(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["agent_id", "message"],
                "properties": {
                    "agent_id": { "type": "string", "description": "The owning Agent." },
                    "message": { "type": "string", "description": "The message." }
                }
            }),
            output_schema: json!({
                "type": "object",
                "properties": {
                    "message": { "type": "string", "description": "The echoed message." }
                }
            }),
            routing: nession_protocol::contracts::mcp::v1::McpToolRouting::Agent,
        }
    }

    fn manifest(tool: McpToolDescriptor) -> McpToolManifest {
        McpToolManifest::new(vec![tool])
    }

    async fn catalog() -> ExtensionToolCatalog {
        let db = Arc::new(
            crate::db::Database::new(":memory:")
                .await
                .expect("in-memory database"),
        );
        ExtensionToolCatalog::new(
            Arc::new(AgentRegistry::new(60, db)),
            Arc::new(CommandBroker::new()),
        )
        .expect("catalog")
    }

    #[tokio::test]
    async fn an_installed_manifest_is_advertised_verbatim() {
        let catalog = catalog().await;
        let tool = descriptor("fixture_echo", "fixture-extension", "echo");
        catalog
            .set_manifest("agent-a", Some(manifest(tool.clone())))
            .expect("manifest installed");

        let advertised = catalog.manifest();
        assert_eq!(advertised.tools, vec![tool]);
        assert_eq!(catalog.catalog().revision(), 2);
    }

    #[tokio::test]
    async fn clearing_a_manifest_removes_its_tools() {
        let catalog = catalog().await;
        catalog
            .set_manifest(
                "agent-a",
                Some(manifest(descriptor("fixture_echo", "ext", "echo"))),
            )
            .expect("manifest installed");
        catalog
            .set_manifest("agent-a", None)
            .expect("manifest cleared");
        assert!(catalog.manifest().tools.is_empty());
    }

    #[tokio::test]
    async fn an_unsupported_manifest_version_is_refused_without_changing_the_catalog() {
        let catalog = catalog().await;
        let mut manifest = manifest(descriptor("fixture_echo", "ext", "echo"));
        manifest.manifest_version = 99;
        let error = catalog
            .set_manifest("agent-a", Some(manifest))
            .expect_err("unsupported version");
        assert!(matches!(error, ManifestError::UnsupportedVersion(99)));
        assert!(catalog.manifest().tools.is_empty());
    }

    #[tokio::test]
    async fn two_agents_cannot_advertise_one_name_with_different_contracts() {
        let catalog = catalog().await;
        catalog
            .set_manifest(
                "agent-a",
                Some(manifest(descriptor("fixture_echo", "ext", "echo"))),
            )
            .expect("first manifest");
        let error = catalog
            .set_manifest(
                "agent-b",
                Some(manifest(descriptor("fixture_echo", "ext", "different"))),
            )
            .expect_err("conflicting contract");
        match error {
            ManifestError::Conflict { name, agent, other } => {
                assert_eq!(name, "fixture_echo");
                assert_eq!(agent, "agent-b");
                assert_eq!(other, "agent-a");
            }
            other => panic!("unexpected error: {other}"),
        }
        // The refused update did not disturb the live generation.
        assert_eq!(
            catalog.manifest().tools,
            vec![descriptor("fixture_echo", "ext", "echo")]
        );
    }

    #[tokio::test]
    async fn identical_same_name_tools_from_two_agents_merge_into_one_definition() {
        let catalog = catalog().await;
        let tool = descriptor("fixture_echo", "ext", "echo");
        catalog
            .set_manifest("agent-a", Some(manifest(tool.clone())))
            .expect("first manifest");
        catalog
            .set_manifest("agent-b", Some(manifest(tool.clone())))
            .expect("second manifest");
        assert_eq!(catalog.manifest().tools, vec![tool]);
    }

    #[tokio::test]
    async fn a_contribution_without_an_agent_id_is_refused() {
        let catalog = catalog().await;
        let mut tool = descriptor("fixture_echo", "ext", "echo");
        tool.input_schema = json!({
            "type": "object",
            "properties": { "message": { "type": "string" } }
        });
        let error = catalog
            .set_manifest("agent-a", Some(manifest(tool)))
            .expect_err("unroutable contribution");
        assert!(matches!(
            error,
            ManifestError::Catalog(CatalogError::MissingRoutingField { .. })
        ));
        assert!(catalog.manifest().tools.is_empty());
    }

    #[tokio::test]
    async fn a_call_for_an_agent_without_a_manifest_fails_closed() {
        let catalog = catalog().await;
        let error = catalog
            .call("agent-unknown", "fixture_echo", serde_json::Map::new())
            .await
            .expect_err("no manifest");
        assert_eq!(error.kind, ToolErrorKind::NotFound);
    }

    // ── product Skill publication across the fleet (`#4579`, SC-04) ─────────

    /// A small capability bundle, as its owner would publish it.
    fn skill_bundle(root: &str, owner: &str, guide: &'static str) -> McpSkillContribution {
        McpSkillContribution {
            owner_id: owner.to_string(),
            owner_version: "1.1.0".to_string(),
            root_name: root.to_string(),
            approved_files: vec![
                McpSkillFile::new(
                    "SKILL.md",
                    format!("---\nname: {root}\ndescription: Use {root}\n---\n\n# {root}\n")
                        .into_bytes(),
                ),
                McpSkillFile::new("references/guide.md", guide.as_bytes().to_vec()),
            ],
        }
    }

    /// The announcement an Agent derives from publishing `bundle`.
    fn announcement(bundle: &McpSkillContribution) -> McpSkillAnnouncement {
        let package = bundle.validate().expect("bundle");
        McpSkillAnnouncement {
            owner_id: package.owner_id().to_string(),
            owner_version: package.owner_version().to_string(),
            root_name: package.root_name().to_string(),
            content_digest: package.content_digest(),
            file_count: u32::try_from(package.file_count()).unwrap_or(u32::MAX),
            byte_size: package.byte_size(),
        }
    }

    fn manifest_with_skill(bundle: &McpSkillContribution) -> McpToolManifest {
        McpToolManifest::with_skills(
            vec![descriptor("fixture_echo", "claude-code", "echo")],
            vec![announcement(bundle)],
        )
    }

    fn published_roots(catalog: &ExtensionToolCatalog) -> Vec<String> {
        catalog
            .catalog()
            .snapshot()
            .skills()
            .packages()
            .iter()
            .map(|package| package.root_name().to_string())
            .collect()
    }

    async fn catalog_with_sources(sources: Vec<McpSkillContribution>) -> ExtensionToolCatalog {
        let db = Arc::new(
            crate::db::Database::new(":memory:")
                .await
                .expect("in-memory database"),
        );
        ExtensionToolCatalog::with_skill_sources(
            Arc::new(AgentRegistry::new(60, db)),
            Arc::new(CommandBroker::new()),
            sources,
        )
        .expect("catalog")
    }

    #[tokio::test]
    async fn an_announcement_alone_publishes_no_skill_and_keeps_the_tools() {
        // The Server holds no bundle: it advertises the capability's Tools, keeps
        // the core Skill, and publishes no Skill for the unproven root.
        let catalog = catalog().await;
        let bundle = skill_bundle("nession-claude", "claude-code", "# guide\n");
        catalog
            .set_manifest("agent-a", Some(manifest_with_skill(&bundle)))
            .expect("manifest installed");
        assert_eq!(published_roots(&catalog), vec!["nession".to_string()]);
        assert_eq!(catalog.manifest().tools.len(), 1);
        assert!(
            catalog
                .catalog()
                .snapshot()
                .skills()
                .package("nession-claude")
                .is_none(),
            "an unproven root is never served as a substitute"
        );
    }

    #[tokio::test]
    async fn a_proven_source_pinned_bundle_publishes_the_capability_skill() {
        let bundle = skill_bundle("nession-claude", "claude-code", "# guide\n");
        let catalog = catalog_with_sources(vec![bundle.clone()]).await;
        catalog
            .set_manifest("agent-a", Some(manifest_with_skill(&bundle)))
            .expect("manifest installed");
        assert_eq!(
            published_roots(&catalog),
            ["nession-claude", "nession"],
            "ordered by entry URI"
        );
        let snapshot = catalog.catalog().snapshot();
        let published = snapshot
            .skills()
            .package("nession-claude")
            .expect("published");
        assert_eq!(
            published.content_digest(),
            announcement(&bundle).content_digest
        );
        assert_eq!(published.owner_id(), "claude-code");
        // The published bytes are readable, not just advertised.
        assert!(published
            .read_result("skill://nession-claude/references/guide.md")
            .is_some());
    }

    #[tokio::test]
    async fn a_different_version_or_digest_is_not_proof() {
        let advertised = skill_bundle("nession-claude", "claude-code", "# guide\n");
        let mut local = skill_bundle("nession-claude", "claude-code", "# guide\n");
        local.owner_version = "1.0.0".to_string();
        let catalog = catalog_with_sources(vec![local]).await;
        catalog
            .set_manifest("agent-a", Some(manifest_with_skill(&advertised)))
            .expect("manifest installed");
        assert_eq!(published_roots(&catalog), vec!["nession".to_string()]);

        // Same identity and version, different bytes: also not proof.
        let conflicting = skill_bundle("nession-claude", "claude-code", "# other bytes\n");
        let catalog = catalog_with_sources(vec![skill_bundle(
            "nession-claude",
            "claude-code",
            "# guide\n",
        )])
        .await;
        catalog
            .set_manifest("agent-a", Some(manifest_with_skill(&conflicting)))
            .expect("manifest installed");
        assert_eq!(published_roots(&catalog), vec!["nession".to_string()]);
    }

    #[tokio::test]
    async fn a_manifest_without_skills_is_the_pre_4579_shape_and_still_routes_tools() {
        // An old Agent advertises Tools only. Its capability keeps working, and no
        // Skill is invented for it.
        let catalog = catalog_with_sources(vec![skill_bundle(
            "nession-claude",
            "claude-code",
            "# guide\n",
        )])
        .await;
        catalog
            .set_manifest(
                "agent-a",
                Some(manifest(descriptor("fixture_echo", "claude-code", "echo"))),
            )
            .expect("legacy manifest installed");
        assert_eq!(catalog.manifest().skills, Vec::new());
        assert_eq!(published_roots(&catalog), vec!["nession".to_string()]);
        assert_eq!(catalog.manifest().tools.len(), 1);
    }

    #[tokio::test]
    async fn two_agents_advertising_one_bundle_publish_one_skill() {
        let bundle = skill_bundle("nession-claude", "claude-code", "# guide\n");
        let catalog = catalog_with_sources(vec![bundle.clone()]).await;
        catalog
            .set_manifest("agent-a", Some(manifest_with_skill(&bundle)))
            .expect("first agent");
        catalog
            .set_manifest("agent-b", Some(manifest_with_skill(&bundle)))
            .expect("second agent");
        let snapshot = catalog.catalog().snapshot();
        assert_eq!(snapshot.skills().len(), 2, "core plus one capability");
        assert_eq!(
            snapshot
                .skills()
                .packages()
                .iter()
                .filter(|package| package.root_name() == "nession-claude")
                .count(),
            1,
            "one Skill per capability, not one per node"
        );
        // A reconnection advertising the same manifest is not a catalog event.
        let revision = catalog.catalog().revision();
        catalog
            .set_manifest("agent-b", Some(manifest_with_skill(&bundle)))
            .expect("unchanged manifest");
        assert_eq!(catalog.catalog().revision(), revision);
    }

    #[tokio::test]
    async fn two_agents_cannot_advertise_one_root_with_different_packages() {
        let catalog = catalog_with_sources(vec![]).await;
        let first = skill_bundle("nession-claude", "claude-code", "# one\n");
        let second = skill_bundle("nession-claude", "claude-code", "# two\n");
        catalog
            .set_manifest("agent-a", Some(manifest_with_skill(&first)))
            .expect("first announcement");
        let revision = catalog.catalog().revision();
        let error = match catalog.set_manifest("agent-b", Some(manifest_with_skill(&second))) {
            Ok(_) => panic!("a contested root must be refused"),
            Err(error) => error,
        };
        match error {
            ManifestError::SkillConflict { root, agent, other } => {
                assert_eq!(root, "nession-claude");
                assert_eq!(agent, "agent-b");
                assert_eq!(other, "agent-a");
            }
            other => panic!("unexpected error: {other}"),
        }
        // The refused update left the live generation exactly as it was.
        assert_eq!(catalog.catalog().revision(), revision);
        // This Server holds no bundle, so it publishes no capability Skill either
        // way; what must be unchanged is the *stored* announcement set — the
        // conflicting Agent was not recorded, so a later rebuild cannot leak it.
        assert!(catalog.manifest().skills.is_empty());
        let stored = catalog.manifests.read().expect("manifests readable");
        assert_eq!(
            stored.keys().cloned().collect::<Vec<_>>(),
            vec!["agent-a".to_string()],
            "the refused Agent's announcement was not stored"
        );
        assert_eq!(stored["agent-a"].skills, vec![announcement(&first)]);
    }

    #[tokio::test]
    async fn an_authorized_uninstall_revokes_the_published_files_immediately() {
        let bundle = skill_bundle("nession-claude", "claude-code", "# guide\n");
        let catalog = catalog_with_sources(vec![bundle.clone()]).await;
        catalog
            .set_manifest("agent-a", Some(manifest_with_skill(&bundle)))
            .expect("installed");
        let published = catalog
            .catalog()
            .snapshot()
            .skills()
            .package("nession-claude")
            .expect("published")
            .entry_uri()
            .to_string();
        assert!(catalog
            .catalog()
            .snapshot()
            .skills()
            .package_for_uri(&published)
            .is_some());

        catalog.set_manifest("agent-a", None).expect("uninstalled");
        let snapshot = catalog.catalog().snapshot();
        assert_eq!(published_roots(&catalog), vec!["nession".to_string()]);
        assert!(
            snapshot.skills().package_for_uri(&published).is_none(),
            "a revoked bundle is not retained as the last valid generation"
        );

        // Re-registration publishes it again, from the same proven bytes.
        catalog
            .set_manifest("agent-a", Some(manifest_with_skill(&bundle)))
            .expect("reinstalled");
        assert_eq!(published_roots(&catalog), ["nession-claude", "nession"]);
    }

    #[tokio::test]
    async fn an_invalid_bundled_bundle_refuses_to_construct_the_catalog() {
        // A Server must never boot holding something it would refuse to serve.
        let db = Arc::new(
            crate::db::Database::new(":memory:")
                .await
                .expect("in-memory database"),
        );
        let mut broken = skill_bundle("Not A Root", "claude-code", "# guide\n");
        broken.root_name = "Not A Root".to_string();
        let error = match ExtensionToolCatalog::with_skill_sources(
            Arc::new(AgentRegistry::new(60, db)),
            Arc::new(CommandBroker::new()),
            vec![broken],
        ) {
            Ok(_) => panic!("a Server must not boot holding an unpublishable bundle"),
            Err(error) => error,
        };
        assert!(matches!(error, CatalogError::SkillProvider { .. }));
    }
}
