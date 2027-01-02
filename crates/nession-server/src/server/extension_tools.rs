//! The Server's validated Extension-contributed MCP Tool catalog
//! (`#3778`, per-Agent compatibility in `#4825`).
//!
//! The Server owns **discovery and routing** for contributions, not their
//! semantics. Each Agent advertises a typed manifest on registration. The
//! Server compares every claimed Tool against the **source-pinned canonical
//! owner catalog** one Tool at a time; the public definition it advertises is
//! always the canonical contract, never whichever registration happened to
//! arrive first. A call names `agent_id` explicitly, is routed only when that
//! Agent's own contract is compatible, and is brokered to exactly that Agent
//! over the canonical `agent.mcp.tool.call` unit.
//!
//! Capability evaluation is fail-closed and per target:
//!
//! * an unsupported manifest version makes that target's capability
//!   unvalidated; no Tool is routed from it;
//! * an Agent whose contract changed for one Tool loses only that Tool's
//!   routability, with an explicit `incompatible` row;
//! * a retired name or a name/owner the canonical inventory does not approve
//!   is never published or routed;
//! * a malformed descriptor is isolated as `invalid` and never refuses another
//!   Agent's compatible Tools.
//!
//! Registration facts are fenced by the Agent's connection generation: a
//! superseded connection cannot replace a newer fact, and a dispatch is
//! refused rather than raced when the generation changes between check and
//! send. A compatibility-only update does not advance the public catalog
//! revision (`tools/list_changed` is a public-contract event).
//!
//! An Agent going offline does not remove its Tools: `tools/list` keeps
//! advertising an approved Tool while a current registration claims it, and
//! `tools/call` answers the truth for the named Agent. Removal is explicit
//! (Agent deletion or a registration with no manifest), never inferred from a
//! transient disconnect.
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

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use nession_mcp::canonical::{
    capability_revision, contract_fingerprint, is_compatible, validate_descriptor,
    validate_instance, CanonicalOwnerCatalog,
};
use nession_mcp::provider::{McpToolContribution, McpToolProvider, ToolProviderError};
use nession_mcp::skills::{
    McpSkillContribution, McpSkillPackage, SkillPackageError, MAX_TRANSFER_BYTES,
};
use nession_mcp::tool::{ToolContent, ToolReply};
use nession_mcp::{CatalogError, McpCatalog, ToolError, ToolErrorKind};
use nession_protocol::contracts::mcp::v1::{
    validate_tool_content_blocks, McpAgentCapability, McpSkillGetPayload, McpSkillPackageReply,
    McpToolCallReply, McpToolCapability, McpToolCapabilityState, McpToolDescriptor,
    McpToolManifest, McpToolsListResponse,
};
use serde_json::{Map, Value};
use tokio::time::timeout;
use tracing::{debug, info, warn};

use crate::registry::{AgentRegistry, AgentStatus};
use crate::server::command_broker::{CommandBroker, ConnectionGeneration};
use crate::server::skill_distribution::{
    acquire_claim, package_payload, SkillClaim, SkillClaimKey, SkillClaimSize, SkillStore,
};

/// How long the Server waits for the owning Agent to answer one contribution
/// call. The MCP service applies its own outer deadline; this one must be at
/// least as generous so a slow owner is reported by its own lane, not raced.
const AGENT_TOOL_CALL_TIMEOUT: Duration = Duration::from_secs(35);

/// Why the published capability catalog could not be built.
#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    /// The composed catalog rejected the candidate.
    #[error(transparent)]
    Catalog(#[from] CatalogError),
}

/// One Agent's registration facts and evaluated per-Tool capability.
#[derive(Debug, Clone, PartialEq)]
struct TargetCapability {
    /// The connection generation that installed this fact.
    generation: ConnectionGeneration,
    /// The Nession version the Agent reported, for diagnostics only.
    software_version: Option<String>,
    /// Whether the advertised manifest envelope was validated. A manifest
    /// version this Server cannot read is a real answer (`false`), not a reason
    /// to keep routing from an older one.
    manifest_valid: bool,
    /// The validated manifest, retained for Skill claims. `None` when the
    /// manifest was absent or unsupported.
    manifest: Option<McpToolManifest>,
    /// One row per canonical public Tool plus every non-canonical name the
    /// manifest claimed, ordered by name.
    tools: BTreeMap<String, McpToolCapability>,
}

impl TargetCapability {
    /// Evaluate one manifest against the approved contracts.
    fn evaluate(
        generation: ConnectionGeneration,
        software_version: Option<String>,
        manifest: Option<&McpToolManifest>,
        canonical: &CanonicalOwnerCatalog,
    ) -> Self {
        let manifest_valid = manifest.is_some_and(McpToolManifest::is_supported);
        let mut tools = BTreeMap::new();
        if let Some(manifest) = manifest.filter(|manifest| manifest.is_supported()) {
            for claimed in &manifest.tools {
                let row = evaluate_claimed_tool(claimed, canonical);
                tools.insert(row.name.clone(), row);
            }
        }
        for approved in canonical.tools() {
            tools
                .entry(approved.descriptor.name.clone())
                .or_insert_with(|| McpToolCapability {
                    name: approved.descriptor.name.clone(),
                    state: McpToolCapabilityState::NotAdvertised,
                    reason: Some("tool_not_advertised".to_string()),
                    contract: None,
                });
        }
        Self {
            generation,
            software_version,
            manifest_valid,
            manifest: manifest.filter(|manifest| manifest.is_supported()).cloned(),
            tools,
        }
    }

    /// The evaluated row for one public Tool.
    fn tool(&self, name: &str) -> Option<&McpToolCapability> {
        self.tools.get(name)
    }

    /// Emit this target's bounded capability diagnostics (`#4825`).
    ///
    /// The fields are the Tool name, the typed state, the stable reason, the
    /// target's contract fingerprint and the software version it reported. A
    /// log-derived metric can group on the bounded `state`/`reason` fields;
    /// Agent identity stays an ordinary log field and never becomes a metric
    /// label value.
    fn log(&self, agent_id: &str) {
        let mut compatible = 0usize;
        for row in self.tools.values() {
            let state = capability_state_name(row.state);
            let contract = row.contract.as_deref().unwrap_or("-");
            let software_version = self.software_version.as_deref().unwrap_or("unknown");
            match row.state {
                McpToolCapabilityState::Compatible => {
                    compatible += 1;
                    debug!(
                        agent = %agent_id,
                        tool = %row.name,
                        state,
                        contract,
                        software_version,
                        "MCP target Tool is compatible"
                    );
                }
                // A Tool the target does not advertise is the normal shape of
                // an older composition; only a changed or unauthorized claim
                // is an actionable warning.
                McpToolCapabilityState::NotAdvertised | McpToolCapabilityState::Invalid => {
                    debug!(
                        agent = %agent_id,
                        tool = %row.name,
                        state,
                        reason = row.reason.as_deref().unwrap_or("-"),
                        contract,
                        software_version,
                        "MCP target Tool is not routable"
                    );
                }
                McpToolCapabilityState::Incompatible | McpToolCapabilityState::Unapproved => {
                    warn!(
                        agent = %agent_id,
                        tool = %row.name,
                        state,
                        reason = row.reason.as_deref().unwrap_or("-"),
                        contract,
                        software_version,
                        "MCP target Tool is not routable"
                    );
                }
                McpToolCapabilityState::Retired => {
                    info!(
                        agent = %agent_id,
                        tool = %row.name,
                        state,
                        reason = row.reason.as_deref().unwrap_or("-"),
                        contract,
                        software_version,
                        "MCP target Tool is not routable"
                    );
                }
            }
        }
        let state = match self.status() {
            AgentMcpCapabilityStatus::DisabledOrNotPublished => "disabled_or_not_published",
            AgentMcpCapabilityStatus::ManifestUnreadableOrIncompatible { .. } => {
                "manifest_unreadable_or_incompatible"
            }
            AgentMcpCapabilityStatus::ManifestValidated { .. } => "validated",
        };
        info!(
            agent = %agent_id,
            manifest_published = true,
            manifest_valid = self.manifest_valid,
            state,
            tools = self.tools.len(),
            compatible,
            software_version = self.software_version.as_deref().unwrap_or("unknown"),
            "MCP target capability evaluated"
        );
    }
}

/// Registration-time MCP manifest observability classification (`#5647`).
///
/// Explicitly distinguishes an Agent that published no MCP Tool manifest (e.g.
/// `[mcp] enabled = false`) from one that published an unreadable or
/// incompatible manifest, and from one with a validated compatible manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentMcpCapabilityStatus {
    /// Agent is registered/observed with no MCP Tool manifest published.
    DisabledOrNotPublished,
    /// Agent published a manifest that failed validation or has no compatible
    /// tools (or incompatible tools).
    ManifestUnreadableOrIncompatible {
        manifest_valid: bool,
        software_version: Option<String>,
        total_tools: usize,
        compatible_tools: usize,
        incompatible_tools: usize,
    },
    /// Agent published a validated manifest with compatible tools.
    ManifestValidated {
        software_version: Option<String>,
        total_tools: usize,
        compatible_tools: usize,
    },
}

impl TargetCapability {
    /// Classify a target capability snapshot for registration/doctor diagnostics.
    pub(crate) fn status(&self) -> AgentMcpCapabilityStatus {
        let total_tools = self.tools.len();
        let compatible_tools = self
            .tools
            .values()
            .filter(|row| row.state == McpToolCapabilityState::Compatible)
            .count();
        let incompatible_tools = self
            .tools
            .values()
            .filter(|row| {
                matches!(
                    row.state,
                    McpToolCapabilityState::Incompatible
                        | McpToolCapabilityState::Invalid
                        | McpToolCapabilityState::Unapproved
                )
            })
            .count();
        if !self.manifest_valid || compatible_tools == 0 {
            AgentMcpCapabilityStatus::ManifestUnreadableOrIncompatible {
                manifest_valid: self.manifest_valid,
                software_version: self.software_version.clone(),
                total_tools,
                compatible_tools,
                incompatible_tools,
            }
        } else {
            AgentMcpCapabilityStatus::ManifestValidated {
                software_version: self.software_version.clone(),
                total_tools,
                compatible_tools,
            }
        }
    }
}

/// The stable bounded name of one capability outcome (`#4825`).
///
/// These names match the wire `snake_case` values, so diagnostics, metrics and
/// callers all speak one vocabulary.
const fn capability_state_name(state: McpToolCapabilityState) -> &'static str {
    match state {
        McpToolCapabilityState::Compatible => "compatible",
        McpToolCapabilityState::Incompatible => "incompatible",
        McpToolCapabilityState::NotAdvertised => "not_advertised",
        McpToolCapabilityState::Retired => "retired",
        McpToolCapabilityState::Unapproved => "unapproved",
        McpToolCapabilityState::Invalid => "invalid",
    }
}

/// Classify one claimed descriptor against the canonical catalog.
fn evaluate_claimed_tool(
    claimed: &McpToolDescriptor,
    canonical: &CanonicalOwnerCatalog,
) -> McpToolCapability {
    let mut row = McpToolCapability {
        name: claimed.name.clone(),
        state: McpToolCapabilityState::Invalid,
        reason: None,
        contract: None,
    };
    if canonical.is_retired(&claimed.name) {
        row.state = McpToolCapabilityState::Retired;
        row.reason = Some("tool_retired".to_string());
        return row;
    }
    if let Err(problem) = validate_descriptor(claimed) {
        row.reason = Some("tool_descriptor_invalid".to_string());
        row.contract = Some(contract_fingerprint(claimed));
        warn!(
            tool = %claimed.name,
            provider = %claimed.provider,
            problem = %problem,
            "MCP isolated a malformed contributed Tool descriptor"
        );
        return row;
    }
    row.contract = Some(contract_fingerprint(claimed));
    match canonical.tool(&claimed.name) {
        Some(approved) if is_compatible(&approved.descriptor, claimed) => {
            row.state = McpToolCapabilityState::Compatible;
        }
        Some(_) => {
            row.state = McpToolCapabilityState::Incompatible;
            row.reason = Some("tool_contract_incompatible".to_string());
        }
        None => {
            row.state = McpToolCapabilityState::Unapproved;
            row.reason = Some("tool_not_approved".to_string());
        }
    }
    row
}

/// The approved public names at least one current registration advertises, in
/// canonical order.
///
/// An incompatible registration still counts: the caller can discover the
/// capability and receives an explicit `unsupported` answer instead of a
/// silently missing Tool. A retired or unapproved claim never counts.
fn published_names(
    targets: &BTreeMap<String, TargetCapability>,
    canonical: &CanonicalOwnerCatalog,
) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for target in targets.values() {
        for (name, row) in &target.tools {
            if matches!(
                row.state,
                McpToolCapabilityState::Compatible | McpToolCapabilityState::Incompatible
            ) {
                names.insert(name.clone());
            }
        }
    }
    names.retain(|name| canonical.tool(name).is_some());
    names
}

/// The Server's one owner of contribution manifests and their advertised
/// catalog.
pub struct ExtensionToolCatalog {
    agent_registry: Arc<AgentRegistry>,
    broker: Arc<CommandBroker>,
    /// State a completed package transfer needs after its request returned.
    shared: CatalogShared,
}

/// One installed list-change announcer.
type ChangeNotifier = Arc<dyn Fn() + Send + Sync>;

/// The cloneable half of the catalog (`#4768`).
///
/// A background package fetch must republish when it completes, so everything it
/// needs is behind `Arc`s: the catalog to swap, the manifests to fence against,
/// the verified package store and the list-change announcer.
#[derive(Clone)]
struct CatalogShared {
    catalog: Arc<McpCatalog>,
    canonical: Arc<CanonicalOwnerCatalog>,
    broker: Arc<CommandBroker>,
    /// The current registration facts per Agent, fenced by connection
    /// generation (`#4825`). This is the source of truth for capability
    /// evidence; the public catalog is derived from it plus the canonical
    /// contracts.
    targets: Arc<RwLock<BTreeMap<String, TargetCapability>>>,
    skill_sources: Arc<Vec<ProvenSkillSource>>,
    skills: Arc<SkillStore>,
    update: Arc<Mutex<()>>,
    notifier: Arc<Mutex<Option<ChangeNotifier>>>,
}

impl CatalogShared {
    fn targets(&self) -> BTreeMap<String, TargetCapability> {
        match self.targets.read() {
            Ok(targets) => targets.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Every package identity the current registrations claim.
    ///
    /// Keyed by full content identity: identical announcements from several
    /// Agents collapse into one claim whose `agents` list every contributor, and
    /// a different version is a different claim rather than an overwrite.
    fn claims(
        &self,
        targets: &BTreeMap<String, TargetCapability>,
    ) -> BTreeMap<SkillClaimKey, SkillClaim> {
        let mut claims: BTreeMap<SkillClaimKey, SkillClaim> = BTreeMap::new();
        for (agent, target) in targets {
            let Some(manifest) = target.manifest.as_ref().filter(|_| target.manifest_valid) else {
                continue;
            };
            for announcement in &manifest.skills {
                // An announcement is untrusted input; it may only become a
                // claim when its identity and shape are usable, and the core
                // bundle is baseline knowledge no Agent can contest.
                if let Err(reason) = nession_mcp::skills::valid_announcement(announcement) {
                    warn!(
                        agent = %agent,
                        skill_root = %announcement.root_name,
                        reason = %reason,
                        "MCP ignored an announced Skill claim"
                    );
                    continue;
                }
                let key = SkillClaimKey::of(announcement);
                let size = SkillClaimSize::of(announcement);
                match claims.get_mut(&key) {
                    Some(existing) => {
                        if existing.size != size {
                            warn!(
                                skill = %key.describe(),
                                "one announced package identity carries different counts; the \
                                 first announcement decides what the bytes must reproduce"
                            );
                        }
                        existing.agents.insert(agent.clone());
                    }
                    None => {
                        claims.insert(
                            key.clone(),
                            SkillClaim {
                                key,
                                size,
                                agents: BTreeSet::from([agent.clone()]),
                            },
                        );
                    }
                }
            }
        }
        claims
    }

    /// Build this generation's providers: canonical routed Tools plus every
    /// Skill this host can actually serve right now.
    ///
    /// A Skill enters the generation only when its exact announced bytes are
    /// available — from this host's own build or from a verified cached
    /// transfer. A pending or failed transfer contributes nothing, so an
    /// unreadable Skill is never advertised.
    fn providers(
        &self,
        names: &BTreeSet<String>,
        claims: &BTreeMap<SkillClaimKey, SkillClaim>,
    ) -> Vec<Arc<dyn McpToolProvider>> {
        let tools: Vec<McpToolDescriptor> = names
            .iter()
            .filter_map(|name| self.canonical.tool(name))
            .map(|approved| approved.descriptor.clone())
            .collect();
        let mut providers: Vec<Arc<dyn McpToolProvider>> =
            vec![Arc::new(CanonicalToolProvider { tools })];
        for source in self.skill_sources.iter() {
            if claims.contains_key(&source.key) {
                providers.push(Arc::new(StaticSkillProvider::new(
                    source.contribution.clone(),
                )));
            }
        }
        let keys: BTreeSet<SkillClaimKey> = claims.keys().cloned().collect();
        for package in self.skills.packages(&keys) {
            providers.push(Arc::new(StaticSkillProvider::new(
                package.to_contribution(),
            )));
        }
        providers
    }

    /// Publish one exact manifest set, then drop packages it no longer claims.
    ///
    /// The candidate generation is built and swapped first: a refused candidate
    /// must leave both the live generation **and** the verified cache exactly as
    /// they were. Only a successful publish may prune revoked bytes.
    fn publish(&self, targets: &BTreeMap<String, TargetCapability>) -> Result<(), CatalogError> {
        let claims = self.claims(targets);
        let names = published_names(targets, &self.canonical);
        let revision = self.catalog.revision();
        self.catalog
            .reconfigure_if_changed(&self.providers(&names, &claims))?;
        let keys: BTreeSet<SkillClaimKey> = claims.keys().cloned().collect();
        let revoked = self.skills.retain(&keys);
        if revoked > 0 {
            info!(
                revoked,
                "MCP revoked cached Skill packages no current registration claims"
            );
        }
        // A compatibility-only or offline update changes capability evidence
        // but not one public definition; announcing `tools/list_changed` for it
        // would make every client re-read an identical catalog (#4825).
        if self.catalog.revision() != revision {
            self.notify();
        }
        Ok(())
    }

    fn notify(&self) {
        let notify = match self.notifier.lock() {
            Ok(notifier) => notifier.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        if let Some(notify) = notify {
            notify();
        }
    }

    /// Republish after a background transfer completed.
    ///
    /// Fencing: the completed package is published only while its identity is
    /// still claimed by a current registration. A late reply that arrives after
    /// an uninstall or a version change is dropped together with its cached
    /// bytes, so revoked content is never republished.
    fn republish_for(&self, key: &SkillClaimKey) {
        let _update = self.lock_update();
        let targets = self.targets();
        let claims = self.claims(&targets);
        if !claims.contains_key(key) {
            let keys: BTreeSet<SkillClaimKey> = claims.keys().cloned().collect();
            self.skills.retain(&keys);
            info!(
                skill = %key.describe(),
                "MCP discarded a completed Skill transfer no registration claims any more"
            );
            return;
        }
        if let Err(error) = self.publish(&targets) {
            warn!(
                skill = %key.describe(),
                reason = %error,
                "MCP could not publish a verified Skill package"
            );
        }
    }

    fn lock_update(&self) -> std::sync::MutexGuard<'_, ()> {
        match self.update.lock() {
            Ok(update) => update,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

impl ExtensionToolCatalog {
    /// A catalog with no contributions and the baseline MCP Tools.
    pub fn new(
        agent_registry: Arc<AgentRegistry>,
        broker: Arc<CommandBroker>,
    ) -> Result<Self, CatalogError> {
        let canonical =
            CanonicalOwnerCatalog::builtin().map_err(|error| CatalogError::Provider {
                provider: "canonical-owner-contracts".to_string(),
                message: error.to_string(),
            })?;
        Self::with_canonical(agent_registry, broker, canonical)
    }

    /// A catalog that serves an explicit approved owner-contract inventory
    /// (`#4825`).
    ///
    /// This is the explicit owner-registration seam: a host that embeds an
    /// additional capability owner supplies its approved contracts instead of
    /// relying on the source-pinned built-in inventory. Production Server
    /// startup uses [`Self::new`] and the checked-in inventory; an integration
    /// test can register its own test owner without publishing it to every
    /// deployment.
    pub fn with_canonical(
        agent_registry: Arc<AgentRegistry>,
        broker: Arc<CommandBroker>,
        canonical: CanonicalOwnerCatalog,
    ) -> Result<Self, CatalogError> {
        Self::build(agent_registry, broker, Vec::new(), Arc::new(canonical))
    }

    /// A catalog that may also publish these source-pinned capability Skills.
    ///
    /// Each bundle is validated here, once, at construction: a Server must never
    /// boot holding a bundle it would later refuse to serve. A build-supplied
    /// bundle is published under the same proof rule as a transferred one — it
    /// must match an exact announcement before it reaches a generation.
    pub fn with_skill_sources(
        agent_registry: Arc<AgentRegistry>,
        broker: Arc<CommandBroker>,
        skill_sources: Vec<McpSkillContribution>,
    ) -> Result<Self, CatalogError> {
        let canonical =
            CanonicalOwnerCatalog::builtin().map_err(|error| CatalogError::Provider {
                provider: "canonical-owner-contracts".to_string(),
                message: error.to_string(),
            })?;
        Self::build(agent_registry, broker, skill_sources, Arc::new(canonical))
    }

    fn build(
        agent_registry: Arc<AgentRegistry>,
        broker: Arc<CommandBroker>,
        skill_sources: Vec<McpSkillContribution>,
        canonical: Arc<CanonicalOwnerCatalog>,
    ) -> Result<Self, CatalogError> {
        let skill_sources: Vec<ProvenSkillSource> = skill_sources
            .into_iter()
            .map(|contribution| {
                let package = contribution.validate().map_err(|source_error| {
                    CatalogError::SkillProvider {
                        provider: contribution.owner_id.clone(),
                        source: source_error,
                    }
                })?;
                Ok(ProvenSkillSource {
                    key: SkillClaimKey {
                        owner_id: package.owner_id().to_string(),
                        root_name: package.root_name().to_string(),
                        owner_version: package.owner_version().to_string(),
                        content_digest: package.content_digest(),
                    },
                    contribution,
                })
            })
            .collect::<Result<_, CatalogError>>()?;
        let catalog = Arc::new(McpCatalog::baseline()?);
        Ok(Self {
            agent_registry,
            broker: Arc::clone(&broker),
            shared: CatalogShared {
                catalog,
                canonical,
                broker,
                targets: Arc::new(RwLock::new(BTreeMap::new())),
                skill_sources: Arc::new(skill_sources),
                skills: Arc::new(SkillStore::default()),
                update: Arc::new(Mutex::new(())),
                notifier: Arc::new(Mutex::new(None)),
            },
        })
    }

    /// Install the mounted endpoint's list-change announcer.
    ///
    /// Called once by `server::mcp::build` after both the catalog and the
    /// service exist. A later explicit manifest install/removal calls it so
    /// connected legacy sessions receive `notifications/tools/list_changed`.
    pub fn set_change_notifier(&self, notifier: ChangeNotifier) {
        let mut installed = match self.shared.notifier.lock() {
            Ok(installed) => installed,
            Err(poisoned) => poisoned.into_inner(),
        };
        *installed = Some(notifier);
    }

    /// The catalog the Server's MCP endpoint advertises.
    pub fn catalog(&self) -> Arc<McpCatalog> {
        Arc::clone(&self.shared.catalog)
    }

    /// The merged, validated manifest every MCP facing host must reproduce.
    pub fn manifest(&self) -> McpToolManifest {
        self.shared.catalog.manifest()
    }

    /// Install one Agent's registration facts, fenced by its connection
    /// generation.
    ///
    /// A superseded connection's fact is ignored rather than allowed to
    /// replace a newer one. An unsupported manifest version is installed as an
    /// explicitly unvalidated capability: this target becomes unsupported
    /// instead of keeping a stale route from software that no longer holds the
    /// connection.
    ///
    /// The public generation is published from the bytes that are already
    /// verified; an announced package that is not cached yet is fetched
    /// asynchronously and published when it completes, without ever blocking
    /// this call on network IO.
    pub async fn install_manifest(
        &self,
        agent_id: &str,
        generation: ConnectionGeneration,
        software_version: Option<String>,
        manifest: Option<McpToolManifest>,
    ) -> Result<(), ManifestError> {
        // Broker authority is read before the publication lock: a newer
        // registration that completes later still wins by the target-generation
        // check below, and a stale dispatch is already refused by the broker's
        // generation comparison.
        if !self
            .shared
            .broker
            .is_current_generation(agent_id, generation)
            .await
        {
            info!(
                agent = %agent_id,
                generation = %generation,
                "MCP ignored a superseded registration's capability facts"
            );
            return Ok(());
        }
        let update = self.shared.lock_update();
        let current = self.shared.targets();
        if current
            .get(agent_id)
            .is_some_and(|target| target.generation > generation)
        {
            info!(
                agent = %agent_id,
                generation = %generation,
                "MCP ignored an older capability fact than the one already installed"
            );
            return Ok(());
        }
        let fact = manifest.map(|manifest| {
            TargetCapability::evaluate(
                generation,
                software_version.clone(),
                Some(&manifest),
                &self.shared.canonical,
            )
        });
        match &fact {
            Some(fact) => fact.log(agent_id),
            None => {
                info!(
                    agent = %agent_id,
                    manifest_published = false,
                    manifest_valid = false,
                    state = "disabled_or_not_published",
                    reason = "mcp_disabled_or_no_manifest",
                    tools = 0usize,
                    compatible = 0usize,
                    software_version = software_version.as_deref().unwrap_or("unknown"),
                    "MCP target capability evaluated"
                );
            }
        }
        let mut candidate = current.clone();
        match fact {
            Some(fact) => {
                candidate.insert(agent_id.to_string(), fact);
            }
            None => {
                candidate.remove(agent_id);
            }
        }
        // A reconnect that advertises the same facts is not a catalog event.
        // It is still a retry opportunity for a package whose earlier transfer
        // was abandoned, so pending claims are scheduled exactly as on a real
        // change.
        if candidate == current {
            let claims = self.shared.claims(&candidate);
            let pending = self.pending_claims(&claims);
            drop(update);
            self.spawn_fetches(pending);
            return Ok(());
        }
        self.shared
            .publish(&candidate)
            .map_err(ManifestError::Catalog)?;
        match self.shared.targets.write() {
            Ok(mut targets) => *targets = candidate.clone(),
            Err(poisoned) => *poisoned.into_inner() = candidate.clone(),
        }
        let claims = self.shared.claims(&candidate);
        let pending = self.pending_claims(&claims);
        drop(update);
        self.spawn_fetches(pending);
        Ok(())
    }

    /// Remove one Agent's capability facts after an explicit Agent deletion.
    ///
    /// Deliberately not generation-fenced: deletion is an explicit
    /// administrative action from a client connection, not a fact about the
    /// Agent's own control connection.
    pub fn clear_manifest(&self, agent_id: &str) -> Result<(), ManifestError> {
        let update = self.shared.lock_update();
        let current = self.shared.targets();
        let mut candidate = current.clone();
        candidate.remove(agent_id);
        if candidate == current {
            return Ok(());
        }
        self.shared
            .publish(&candidate)
            .map_err(ManifestError::Catalog)?;
        match self.shared.targets.write() {
            Ok(mut targets) => *targets = candidate,
            Err(poisoned) => *poisoned.into_inner() = candidate,
        }
        drop(update);
        Ok(())
    }

    /// The per-Agent capability evidence and its contract fingerprint.
    ///
    /// Includes registered Agents that have not advertised a manifest, so a
    /// routing host can classify them instead of guessing. Liveness is
    /// excluded from the fingerprint: an ordinary offline/reconnect does not
    /// invalidate a listing cursor (`#4825`).
    pub async fn capability_snapshot(
        &self,
    ) -> Result<(Vec<McpAgentCapability>, String), ToolError> {
        let targets = self.shared.targets();
        let agents = self.agent_registry.list().await;
        let mut ids: BTreeSet<String> = agents.iter().map(|agent| agent.agent_id.clone()).collect();
        ids.extend(targets.keys().cloned());
        let not_advertised = || -> Vec<McpToolCapability> {
            self.shared
                .canonical
                .tools()
                .map(|approved| McpToolCapability {
                    name: approved.descriptor.name.clone(),
                    state: McpToolCapabilityState::NotAdvertised,
                    reason: Some("tool_not_advertised".to_string()),
                    contract: None,
                })
                .collect()
        };
        let mut rows = Vec::with_capacity(ids.len());
        for agent_id in ids {
            let target = targets.get(&agent_id);
            let tools = match target {
                Some(target) if target.manifest_valid => target.tools.values().cloned().collect(),
                _ => not_advertised(),
            };
            rows.push(McpAgentCapability {
                agent_id: agent_id.clone(),
                manifest_valid: target.is_some_and(|target| target.manifest_valid),
                software_version: target
                    .and_then(|target| target.software_version.clone())
                    .or_else(|| {
                        agents
                            .iter()
                            .find(|agent| agent.agent_id == agent_id)
                            .map(|agent| agent.metadata.nession_version.clone())
                    }),
                tools,
            });
        }
        let revision = capability_revision(&rows);
        Ok((rows, revision))
    }

    /// The response a standalone or Agent-embedded host reads from
    /// `server.mcp.tools.list`.
    pub async fn tools_list_response(&self) -> McpToolsListResponse {
        match self.capability_snapshot().await {
            Ok((capabilities, revision)) => McpToolsListResponse {
                manifest: self.manifest(),
                capabilities,
                capability_revision: Some(revision),
            },
            Err(error) => {
                warn!(
                    reason = %error,
                    "MCP could not read the per-Agent capability snapshot"
                );
                McpToolsListResponse {
                    manifest: self.manifest(),
                    capabilities: Vec::new(),
                    capability_revision: None,
                }
            }
        }
    }

    /// The claims whose exact bytes this host does not hold yet.
    ///
    /// A build-supplied bundle needs no transfer; a cached package needs none
    /// either. Everything else becomes one bounded background fetch.
    fn pending_claims(&self, claims: &BTreeMap<SkillClaimKey, SkillClaim>) -> Vec<SkillClaim> {
        claims
            .values()
            .filter(|claim| self.shared.skills.package(&claim.key).is_none())
            .filter(|claim| {
                !self
                    .shared
                    .skill_sources
                    .iter()
                    .any(|source| source.key == claim.key)
            })
            .cloned()
            .collect()
    }

    fn spawn_fetches(&self, claims: Vec<SkillClaim>) {
        for claim in claims {
            // One transfer per content identity, even when several manifest
            // updates race; a later claim joins the running transfer.
            let Some(guard) = self.shared.skills.begin_fetch(&claim) else {
                continue;
            };
            // A fetch needs an async runtime. A sync caller without one simply
            // keeps the announced-but-unpublished state, and the next manifest
            // update tries again rather than panicking the Server. Dropping the
            // guard releases the in-flight marker.
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                warn!(
                    skill = %claim.key.describe(),
                    "no async runtime is available to fetch this Skill package; it will be retried on the next manifest update"
                );
                continue;
            };
            let shared = self.shared.clone();
            runtime.spawn(async move {
                if acquire_claim(
                    shared.broker.clone(),
                    guard,
                    claim.clone(),
                    crate::server::skill_distribution::FETCH_ATTEMPTS,
                )
                .await
                .is_some()
                {
                    shared.republish_for(&claim.key);
                }
            });
        }
    }

    /// Answer a standalone host's request for one exact verified package
    /// (`#4768`).
    ///
    /// The answer comes from the verified store, and only for an identity a
    /// current registration still claims: the store is never a source of truth
    /// of its own. On a miss the Server fetches from a contributor that
    /// advertises this exact identity, verifies the bytes, caches them and
    /// answers — the same rule as background acquisition, bounded by the same
    /// deadline, and fenced the same way: a transfer that completes after its
    /// claim was revoked is discarded rather than served.
    pub async fn skill_package(&self, request: &McpSkillGetPayload) -> McpSkillPackageReply {
        let key = SkillClaimKey {
            owner_id: request.owner_id.clone(),
            root_name: request.root_name.clone(),
            owner_version: request.owner_version.clone(),
            content_digest: request.content_digest.clone(),
        };
        let claims = self.shared.claims(&self.shared.targets());
        let Some(claim) = claims.get(&key).cloned() else {
            return McpSkillPackageReply::failure(
                "not_found",
                format!("no registered Agent advertises package {}", key.describe()),
            );
        };
        if let Some(package) = self.shared.skills.package(&key) {
            return transfer_reply(&package);
        }
        if let Some(source) = self
            .shared
            .skill_sources
            .iter()
            .find(|source| source.key == key)
        {
            if let Ok(package) = source.contribution.validate() {
                return transfer_reply(&package);
            }
        }
        let Some(guard) = self.shared.skills.begin_fetch(&claim) else {
            return McpSkillPackageReply::failure(
                "unavailable",
                "a transfer for this exact package is already in flight; retry shortly",
            );
        };
        // One attempt per contributor: a request is not the place for a long
        // retry loop. The standalone host refreshes again on its own schedule,
        // and the next manifest update retries in the background.
        match acquire_claim(self.shared.broker.clone(), guard, claim, 1).await {
            Some(package) => {
                // Fence against a claim removed while the transfer ran; a
                // completed reply must never resurrect revoked bytes.
                let update = self.shared.lock_update();
                let current = self.shared.claims(&self.shared.targets());
                if !current.contains_key(&key) {
                    let keys: BTreeSet<SkillClaimKey> = current.keys().cloned().collect();
                    self.shared.skills.retain(&keys);
                    drop(update);
                    return McpSkillPackageReply::failure(
                        "not_found",
                        format!(
                            "the registration that claimed package {} is gone",
                            key.describe()
                        ),
                    );
                }
                drop(update);
                // The on-demand lane is an acquisition path like any other:
                // publish the verified bytes so this host's own endpoint serves
                // them too.
                self.shared.republish_for(&key);
                transfer_reply(&package)
            }
            None => McpSkillPackageReply::failure(
                "unavailable",
                "no contributor delivered a verified package for this identity",
            ),
        }
    }

    /// Route one contributed call to the Agent the caller named.
    pub async fn call(
        &self,
        agent_id: &str,
        tool: &str,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        self.call_reply_with_contract(agent_id, tool, None, arguments)
            .await
            .map(|reply| reply.structured)
    }

    /// Route one contributed call and preserve any bounded native MCP content
    /// blocks returned alongside the structured reply (`#5521`).
    pub async fn call_reply(
        &self,
        agent_id: &str,
        tool: &str,
        arguments: Map<String, Value>,
    ) -> Result<ToolReply, ToolError> {
        self.call_reply_with_contract(agent_id, tool, None, arguments)
            .await
    }

    /// Route one contributed call after checking the caller's expected
    /// contract, when it states one (`#4825`).
    ///
    /// A caller that names a fingerprint different from this Server's approved
    /// public contract is refused before any Agent is contacted: executing
    /// against a contract the caller did not expect is exactly the ambiguity
    /// the canonical catalog exists to remove.
    pub async fn call_with_contract(
        &self,
        agent_id: &str,
        tool: &str,
        expected_contract: Option<&str>,
        arguments: Map<String, Value>,
    ) -> Result<Value, ToolError> {
        self.call_reply_with_contract(agent_id, tool, expected_contract, arguments)
            .await
            .map(|reply| reply.structured)
    }

    /// Route one contributed call after checking the caller's expected
    /// contract, preserving bounded native MCP content blocks (`#5521`).
    pub async fn call_reply_with_contract(
        &self,
        agent_id: &str,
        tool: &str,
        expected_contract: Option<&str>,
        arguments: Map<String, Value>,
    ) -> Result<ToolReply, ToolError> {
        if self.shared.canonical.is_retired(tool) {
            return Err(nession_mcp::lifecycle::ToolLifecycleLedger::builtin()
                .retired_entry(tool)
                .map(nession_mcp::lifecycle::ToolLifecycleEntry::retired_error)
                .unwrap_or_else(|| {
                    ToolError::unsupported(
                        "tool_retired",
                        format!(
                            "MCP Tool `{tool}` has been retired by its owner and is never routed"
                        ),
                    )
                }));
        }
        let Some(approved) = self.shared.canonical.tool(tool) else {
            return Err(ToolError::unsupported(
                "tool_not_approved",
                format!("MCP Tool `{tool}` is not in the approved public catalog"),
            ));
        };
        if let Some(expected) = expected_contract {
            if expected != approved.fingerprint {
                return Err(ToolError::unsupported(
                    "tool_contract_incompatible",
                    format!(
                        "the call expects `{tool}` contract `{expected}`, but this Server's \
                         approved public contract is `{}`; the call was not executed",
                        approved.fingerprint
                    ),
                ));
            }
        }
        let target = match self.shared.targets.read() {
            Ok(targets) => targets.get(agent_id).cloned(),
            Err(poisoned) => poisoned.into_inner().get(agent_id).cloned(),
        };
        let Some(target) = target else {
            // An unknown Agent is a discovery fact, not a capability verdict.
            // A registered Agent with no capability fact is a real answer too,
            // but a different one: its manifest was never published/validated.
            if self.agent_registry.get(agent_id).await.is_none() {
                info!(
                    agent = %agent_id,
                    tool = %tool,
                    state = "agent_unknown",
                    reason = "agent_unknown",
                    "MCP refused a contributed Tool call: unknown Agent"
                );
                return Err(ToolError::with_reason(
                    ToolErrorKind::Unavailable,
                    "agent_unknown",
                    format!("Agent '{agent_id}' is not in the registry"),
                ));
            }
            info!(
                agent = %agent_id,
                tool = %tool,
                state = "not_advertised",
                diagnostic_state = "mcp_disabled_or_no_manifest",
                reason = "manifest_unvalidated",
                "MCP refused a contributed Tool call: MCP disabled or no manifest published"
            );
            return Err(ToolError::unsupported(
                "manifest_unvalidated",
                format!("Agent '{agent_id}' advertises no validated MCP Tool manifest"),
            ));
        };
        if !target.manifest_valid {
            info!(
                agent = %agent_id,
                tool = %tool,
                state = "not_advertised",
                diagnostic_state = "manifest_unreadable_or_incompatible",
                reason = "manifest_unvalidated",
                software_version = target.software_version.as_deref().unwrap_or("unknown"),
                "MCP refused a contributed Tool call: manifest published but unreadable/incompatible"
            );
            return Err(ToolError::unsupported(
                "manifest_unvalidated",
                format!(
                    "Agent '{agent_id}' advertised an MCP Tool manifest this Server could not \
                     validate"
                ),
            ));
        }
        let compatibility = target.tool(tool);
        if !matches!(
            compatibility.map(|row| row.state),
            Some(McpToolCapabilityState::Compatible)
        ) {
            let reason = compatibility
                .and_then(|row| row.reason.clone())
                .unwrap_or_else(|| "tool_not_advertised".to_string());
            let state = compatibility
                .map(|row| capability_state_name(row.state))
                .unwrap_or("not_advertised");
            warn!(
                agent = %agent_id,
                tool = %tool,
                state,
                reason = %reason,
                target_contract = compatibility
                    .and_then(|row| row.contract.as_deref())
                    .unwrap_or("-"),
                public_contract = %approved.fingerprint,
                "MCP refused a contributed Tool call on an incompatible target"
            );
            return Err(ToolError::unsupported(
                reason,
                format!(
                    "Agent '{agent_id}' cannot serve `{tool}` under the approved contract \
                     ({state}); this is a target capability refusal, not a missing resource"
                ),
            ));
        }
        if let Err(problem) = validate_instance(
            &approved.descriptor.input_schema,
            &Value::Object(arguments.clone()),
        ) {
            return Err(ToolError::invalid_argument(format!(
                "arguments for `{tool}` do not satisfy the approved input contract: {problem}"
            )));
        }
        match self.agent_registry.get(agent_id).await {
            Some(agent) if agent.status == AgentStatus::Online => {}
            Some(agent) => {
                return Err(ToolError::with_reason(
                    ToolErrorKind::Unavailable,
                    "agent_offline",
                    format!("Agent '{agent_id}' is {}", agent_status(&agent.status)),
                ))
            }
            None => {
                return Err(ToolError::with_reason(
                    ToolErrorKind::Unavailable,
                    "agent_unknown",
                    format!("Agent '{agent_id}' is not in the registry"),
                ))
            }
        }

        let request_id = uuid::Uuid::new_v4().to_string();
        let payload = serde_json::json!({
            "request_id": request_id,
            "agent_id": agent_id,
            "tool": tool,
            "contract": approved.fingerprint,
            "arguments": Value::Object(arguments),
        });
        // Generation pin: the check and the send use one broker lock, so a
        // reconnect between the capability check above and this dispatch is a
        // refusal, never execution against the wrong connection fact.
        let receiver = match self
            .broker
            .send_command_for_generation(
                agent_id,
                target.generation,
                "agent.mcp.tool.call",
                &request_id,
                payload,
            )
            .await
        {
            Ok(receiver) => receiver,
            Err(crate::server::command_broker::GenerationSendError::Superseded) => {
                return Err(ToolError::with_reason(
                    ToolErrorKind::Unavailable,
                    "capability_generation_changed",
                    format!(
                        "Agent '{agent_id}' replaced the registration that advertised `{tool}` \
                         before the call was dispatched; it was not executed"
                    ),
                ))
            }
            Err(crate::server::command_broker::GenerationSendError::NoConnection) => {
                return Err(ToolError::with_reason(
                    ToolErrorKind::Unavailable,
                    "agent_unavailable",
                    format!("Agent '{agent_id}' has no control connection to receive `{tool}`"),
                ))
            }
        };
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
            let result = reply.result.ok_or_else(|| {
                ToolError::backend(format!(
                    "Agent '{agent_id}' reported success for `{tool}` without a result"
                ))
            })?;
            if let Err(problem) = validate_instance(&approved.descriptor.output_schema, &result) {
                return Err(ToolError::backend(format!(
                    "Agent '{agent_id}' reported success for `{tool}` outside the approved output \
                     contract: {problem}"
                )));
            }
            if let Err(problem) = validate_tool_content_blocks(&reply.content) {
                return Err(ToolError::backend(format!(
                    "Agent '{agent_id}' reported success for `{tool}` with invalid content blocks: \
                     {problem}"
                )));
            }
            let mut tool_reply = ToolReply::from_value(result).with_hints(reply.hints);
            if !tool_reply.is_error {
                for block in reply.content {
                    tool_reply = tool_reply.with_content(ToolContent::from(block));
                }
            }
            return Ok(tool_reply);
        }
        let error =
            reply
                .error
                .unwrap_or_else(|| nession_protocol::contracts::mcp::v1::McpToolCallError {
                    kind: "backend".to_string(),
                    reason: None,
                    message: "the owning Agent refused the call without a reason".to_string(),
                    field: None,
                    condition: None,
                    retryable: None,
                    remediation: None,
                });
        let kind = ToolErrorKind::from_wire(&error.kind);
        let mapped = match error.reason {
            Some(reason) => ToolError::with_reason(kind, reason, error.message),
            None => ToolError::new(kind, error.message),
        };
        Err(mapped
            .with_diagnostic(
                error.field,
                error.condition,
                error.retryable,
                error.remediation,
            )
            .with_hints(reply.hints))
    }
}

/// One package as the reply a standalone host can actually receive (`#4768`).
///
/// The answer travels in one WebSocket message; a package above the transfer
/// bound is refused with a named diagnostic instead of an oversized frame that
/// would fail in the transport.
fn transfer_reply(package: &McpSkillPackage) -> McpSkillPackageReply {
    if package.byte_size() > MAX_TRANSFER_BYTES {
        return McpSkillPackageReply::failure(
            "unavailable",
            format!(
                "`{}` is {} bytes, above the {MAX_TRANSFER_BYTES} byte internal transfer bound",
                package.root_name(),
                package.byte_size()
            ),
        );
    }
    nession_mcp::skills::bounded_transfer_reply(McpSkillPackageReply::delivered(package_payload(
        package,
    )))
}

fn agent_status(status: &AgentStatus) -> &'static str {
    match status {
        AgentStatus::Online => "online",
        AgentStatus::Offline => "offline",
        AgentStatus::Degraded => "degraded",
    }
}

/// One product Skill bundle this Server build carries (`#4768`).
///
/// The key is the same full content identity a transferred package is verified
/// against, so a build-supplied bundle and a fetched one are published by one
/// rule: it must match an exact announcement.
struct ProvenSkillSource {
    contribution: McpSkillContribution,
    key: SkillClaimKey,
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

/// The public catalog's provider: the approved canonical descriptor for every
/// name a current registration advertises.
///
/// The descriptor is never taken from an Agent's manifest. That is what makes
/// the public contract independent of registration order and software version:
/// two Agents, one old and one new, advertise the same approved definition, and
/// only the per-target evidence says which of them can actually serve it.
struct CanonicalToolProvider {
    tools: Vec<McpToolDescriptor>,
}

impl McpToolProvider for CanonicalToolProvider {
    fn provider_name(&self) -> &str {
        "canonical-owner-contracts"
    }

    fn tools(&self) -> Result<Vec<Arc<dyn nession_mcp::ToolHandler>>, ToolProviderError> {
        Ok(self
            .contributions()?
            .into_iter()
            .map(|contribution| contribution.handler)
            .collect())
    }

    fn contributions(&self) -> Result<Vec<McpToolContribution>, ToolProviderError> {
        Ok(self
            .tools
            .iter()
            .cloned()
            .map(McpToolContribution::routed)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::AgentInfo;
    use nession_mcp::skills::McpSkillFile;
    use nession_protocol::contracts::agent::v1::AgentMetadata;
    use nession_protocol::contracts::mcp::v1::{
        McpSkillAnnouncement, McpToolCapabilityState, McpToolRouting,
    };
    use nession_protocol::ProtocolManifest;
    use serde_json::json;

    const STATUS: &str = "nession_claude_status";

    fn canonical() -> CanonicalOwnerCatalog {
        CanonicalOwnerCatalog::builtin().expect("canonical inventory")
    }

    /// The approved public descriptor for one Tool.
    fn approved(name: &str) -> McpToolDescriptor {
        canonical()
            .tool(name)
            .expect("approved Tool")
            .descriptor
            .clone()
    }

    /// A well-formed descriptor with the public name and owner, but a changed
    /// input contract: an optional parameter a newer owner would accept.
    fn changed(name: &str) -> McpToolDescriptor {
        let mut tool = approved(name);
        let mut input = tool
            .input_schema
            .as_object()
            .expect("input schema object")
            .clone();
        input.insert("changed".to_string(), json!({ "type": "string" }));
        tool.input_schema = Value::Object(input);
        tool
    }

    /// A well-formed descriptor carrying one approved name but no routable
    /// `agent_id`: malformed evidence, not a changed contract.
    fn unroutable(name: &str) -> McpToolDescriptor {
        let mut tool = approved(name);
        tool.input_schema = json!({
            "type": "object",
            "properties": { "message": { "type": "string" } }
        });
        tool
    }

    /// The approved shape carrying another public name, as a stale or future
    /// owner would claim it.
    fn named(name: &str) -> McpToolDescriptor {
        let mut tool = approved(STATUS);
        tool.name = name.to_string();
        tool
    }

    fn tool_manifest(tool: McpToolDescriptor) -> McpToolManifest {
        McpToolManifest::new(vec![tool])
    }

    /// Valid arguments for the canonical `nession_claude_status` contract.
    fn arguments() -> Map<String, Value> {
        match json!({
            "agent_id": "agent-a",
            "session_id": "agent-a:work",
        }) {
            Value::Object(map) => map,
            other => panic!("expected object arguments, got {other}"),
        }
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

    fn next_generation(catalog: &ExtensionToolCatalog) -> ConnectionGeneration {
        catalog.shared.broker.new_connection_generation()
    }

    async fn install_at(
        catalog: &ExtensionToolCatalog,
        agent: &str,
        generation: ConnectionGeneration,
        manifest: McpToolManifest,
    ) {
        catalog
            .install_manifest(agent, generation, None, Some(manifest))
            .await
            .expect("manifest installed");
    }

    async fn install(
        catalog: &ExtensionToolCatalog,
        agent: &str,
        manifest: McpToolManifest,
    ) -> ConnectionGeneration {
        let generation = next_generation(catalog);
        install_at(catalog, agent, generation, manifest).await;
        generation
    }

    async fn snapshot_rows(catalog: &ExtensionToolCatalog) -> Vec<McpAgentCapability> {
        catalog
            .capability_snapshot()
            .await
            .expect("capability snapshot")
            .0
    }

    fn row_of<'a>(rows: &'a [McpAgentCapability], agent: &str) -> &'a McpAgentCapability {
        rows.iter()
            .find(|row| row.agent_id == agent)
            .unwrap_or_else(|| panic!("no capability row for {agent}"))
    }

    fn state_of(rows: &[McpAgentCapability], agent: &str, tool: &str) -> McpToolCapabilityState {
        row_of(rows, agent)
            .tools
            .iter()
            .find(|row| row.name == tool)
            .unwrap_or_else(|| panic!("no capability row for {tool} on {agent}"))
            .state
    }

    /// Register one Agent fact so capability snapshots include it, without
    /// necessarily installing an MCP manifest.
    async fn register_agent(catalog: &ExtensionToolCatalog, agent_id: &str, version: &str) {
        catalog
            .agent_registry
            .register(AgentInfo {
                agent_id: agent_id.to_string(),
                hostname: "host".to_string(),
                ip_address: "10.0.0.1".to_string(),
                port: 19091,
                display_name: None,
                connect_url: None,
                addresses: vec![],
                registered_at: chrono::Utc::now(),
                last_heartbeat: chrono::Utc::now(),
                status: AgentStatus::Online,
                metadata: AgentMetadata {
                    tmux_version: "3.4".to_string(),
                    os_version: "Linux".to_string(),
                    nession_version: version.to_string(),
                    image_tag: "test".to_string(),
                    architecture: String::new(),
                    os: String::new(),
                    variant: None,
                },
                session_count: 0,
                active_sessions: 0,
                protocol_manifest: Some(ProtocolManifest {
                    provider: agent_id.to_string(),
                    protocols: BTreeMap::new(),
                    p2p_preparation_safe: None,
                    software_version: None,
                }),
                agent_token: None,
                probe_generation: 0,
                offline_generation: 0,
                registry_revision: 1,
                connectivity_generation: 0,
            })
            .await;
    }

    // ── per-Agent capability evaluation (`#4825`) ────────────────────────────

    #[tokio::test]
    async fn an_installed_manifest_advertises_the_canonical_definition() {
        // The Agent's copy is evidence, not the public contract: an older
        // release's description-only difference must not change what callers
        // discover.
        let catalog = catalog().await;
        let mut claimed = approved(STATUS);
        claimed.description = "an older release's description".to_string();
        install(&catalog, "agent-a", tool_manifest(claimed)).await;

        assert_eq!(catalog.manifest().tools, vec![approved(STATUS)]);
        assert_eq!(catalog.catalog().revision(), 2);
        assert_eq!(
            state_of(&snapshot_rows(&catalog).await, "agent-a", STATUS),
            McpToolCapabilityState::Compatible,
            "an explanatory description is not part of the semantic contract"
        );
    }

    #[tokio::test]
    async fn clearing_a_manifest_removes_its_tools() {
        let catalog = catalog().await;
        install(&catalog, "agent-a", tool_manifest(approved(STATUS))).await;
        catalog.clear_manifest("agent-a").expect("manifest cleared");
        assert!(catalog.manifest().tools.is_empty());
    }

    #[tokio::test]
    async fn an_unsupported_manifest_version_is_installed_as_unvalidated() {
        // The target is not routed from an older fact, and it does not fail
        // registration: the Agent keeps serving Sessions while its contributed
        // Tools are explicitly unvalidated.
        let catalog = catalog().await;
        let mut manifest = tool_manifest(approved(STATUS));
        manifest.manifest_version = 99;
        install(&catalog, "agent-a", manifest).await;

        assert!(catalog.manifest().tools.is_empty());
        let rows = snapshot_rows(&catalog).await;
        let row = row_of(&rows, "agent-a");
        assert!(!row.manifest_valid);
        assert!(row
            .tools
            .iter()
            .all(|tool| tool.state == McpToolCapabilityState::NotAdvertised));
    }

    #[tokio::test]
    async fn an_incompatible_contract_is_published_but_not_routed_to_that_agent() {
        let catalog = catalog().await;
        install(&catalog, "agent-a", tool_manifest(approved(STATUS))).await;
        install(&catalog, "agent-b", tool_manifest(changed(STATUS))).await;

        // The approved definition is still discoverable once.
        assert_eq!(catalog.manifest().tools, vec![approved(STATUS)]);
        let rows = snapshot_rows(&catalog).await;
        assert_eq!(
            state_of(&rows, "agent-a", STATUS),
            McpToolCapabilityState::Compatible
        );
        assert_eq!(
            state_of(&rows, "agent-b", STATUS),
            McpToolCapabilityState::Incompatible
        );

        // Only the changed target is refused, with an explicit reason.
        let error = catalog
            .call("agent-b", STATUS, arguments())
            .await
            .expect_err("incompatible target");
        assert_eq!(error.kind, ToolErrorKind::Unsupported);
        assert_eq!(error.reason.as_deref(), Some("tool_contract_incompatible"));

        // The compatible target gets past compatibility and input validation;
        // the test registry has no live Agent, so the refusal is liveness, not
        // capability.
        let error = catalog
            .call("agent-a", STATUS, arguments())
            .await
            .expect_err("no registered Agent");
        assert_eq!(error.kind, ToolErrorKind::Unavailable);
        assert_eq!(error.reason.as_deref(), Some("agent_unknown"));
    }

    #[tokio::test]
    async fn a_routing_only_change_is_incompatible() {
        // The read's output already carries the list envelope, so the changed
        // routing is structurally valid evidence of a different contract — not
        // a malformed descriptor.
        let catalog = catalog().await;
        let mut claimed = approved("nession_claude_get_conversation");
        claimed.routing = McpToolRouting::ResourceList;
        install(&catalog, "agent-a", tool_manifest(claimed)).await;

        assert_eq!(
            state_of(
                &snapshot_rows(&catalog).await,
                "agent-a",
                "nession_claude_get_conversation"
            ),
            McpToolCapabilityState::Incompatible
        );
        let error = catalog
            .call("agent-a", "nession_claude_get_conversation", Map::new())
            .await
            .expect_err("changed routing");
        assert_eq!(error.kind, ToolErrorKind::Unsupported);
        assert_eq!(error.reason.as_deref(), Some("tool_contract_incompatible"));
    }

    #[tokio::test]
    async fn an_output_only_change_is_incompatible() {
        let catalog = catalog().await;
        let mut claimed = approved(STATUS);
        claimed.output_schema = json!({
            "type": "object",
            "properties": { "summary": { "type": "string" } },
            "required": ["summary"],
            "additionalProperties": false
        });
        install(&catalog, "agent-a", tool_manifest(claimed)).await;

        assert_eq!(
            state_of(&snapshot_rows(&catalog).await, "agent-a", STATUS),
            McpToolCapabilityState::Incompatible
        );
        let error = catalog
            .call("agent-a", STATUS, Map::new())
            .await
            .expect_err("changed output");
        assert_eq!(error.reason.as_deref(), Some("tool_contract_incompatible"));
    }

    #[tokio::test]
    async fn a_different_owner_is_incompatible() {
        let catalog = catalog().await;
        let mut claimed = approved(STATUS);
        claimed.provider = "another-owner".to_string();
        install(&catalog, "agent-a", tool_manifest(claimed)).await;

        assert_eq!(
            state_of(&snapshot_rows(&catalog).await, "agent-a", STATUS),
            McpToolCapabilityState::Incompatible
        );
        let error = catalog
            .call("agent-a", STATUS, Map::new())
            .await
            .expect_err("different owner");
        assert_eq!(error.reason.as_deref(), Some("tool_contract_incompatible"));
    }

    #[tokio::test]
    async fn a_malformed_claim_does_not_displace_another_agents_valid_capability() {
        let catalog = catalog().await;
        install(&catalog, "agent-a", tool_manifest(approved(STATUS))).await;
        install(&catalog, "agent-b", tool_manifest(unroutable(STATUS))).await;

        assert_eq!(catalog.manifest().tools, vec![approved(STATUS)]);
        let rows = snapshot_rows(&catalog).await;
        assert_eq!(
            state_of(&rows, "agent-a", STATUS),
            McpToolCapabilityState::Compatible
        );
        assert_eq!(
            state_of(&rows, "agent-b", STATUS),
            McpToolCapabilityState::Invalid
        );
        // The valid target keeps routing; the malformed one is refused.
        let error = catalog
            .call("agent-a", STATUS, arguments())
            .await
            .expect_err("no registered Agent");
        assert_eq!(error.reason.as_deref(), Some("agent_unknown"));
        let error = catalog
            .call("agent-b", STATUS, arguments())
            .await
            .expect_err("malformed target");
        assert_eq!(error.reason.as_deref(), Some("tool_descriptor_invalid"));
    }

    #[tokio::test]
    async fn identical_same_name_tools_from_two_agents_publish_one_definition() {
        let catalog = catalog().await;
        install(&catalog, "agent-a", tool_manifest(approved(STATUS))).await;
        install(&catalog, "agent-b", tool_manifest(approved(STATUS))).await;

        assert_eq!(catalog.manifest().tools, vec![approved(STATUS)]);
        let rows = snapshot_rows(&catalog).await;
        assert_eq!(
            state_of(&rows, "agent-a", STATUS),
            McpToolCapabilityState::Compatible
        );
        assert_eq!(
            state_of(&rows, "agent-b", STATUS),
            McpToolCapabilityState::Compatible
        );

        // A reconnect that advertises the same facts is not a catalog event.
        let revision = catalog.catalog().revision();
        install(&catalog, "agent-b", tool_manifest(approved(STATUS))).await;
        assert_eq!(catalog.catalog().revision(), revision);
    }

    #[tokio::test]
    async fn an_unroutable_descriptor_is_isolated_and_never_published() {
        let catalog = catalog().await;
        install(&catalog, "agent-a", tool_manifest(unroutable(STATUS))).await;

        assert!(catalog.manifest().tools.is_empty());
        let rows = snapshot_rows(&catalog).await;
        assert_eq!(
            state_of(&rows, "agent-a", STATUS),
            McpToolCapabilityState::Invalid
        );
        let error = catalog
            .call("agent-a", STATUS, arguments())
            .await
            .expect_err("malformed target descriptor");
        assert_eq!(error.kind, ToolErrorKind::Unsupported);
        assert_eq!(error.reason.as_deref(), Some("tool_descriptor_invalid"));
    }

    #[tokio::test]
    async fn a_call_for_an_agent_without_a_manifest_fails_closed() {
        let catalog = catalog().await;
        register_agent(&catalog, "agent-idle", "1.1.0").await;
        let error = catalog
            .call("agent-idle", STATUS, arguments())
            .await
            .expect_err("no manifest");
        assert_eq!(error.kind, ToolErrorKind::Unsupported);
        assert_eq!(error.reason.as_deref(), Some("manifest_unvalidated"));
    }

    #[tokio::test]
    async fn a_call_for_an_unregistered_agent_is_unavailable_not_missing() {
        let catalog = catalog().await;
        let error = catalog
            .call("agent-unknown", STATUS, arguments())
            .await
            .expect_err("unknown agent");
        assert_eq!(error.kind, ToolErrorKind::Unavailable);
        assert_eq!(error.reason.as_deref(), Some("agent_unknown"));
    }

    #[tokio::test]
    async fn a_retired_tool_is_never_published_or_routed() {
        let catalog = catalog().await;
        install(
            &catalog,
            "agent-a",
            tool_manifest(named("nession_claude_get_transcript")),
        )
        .await;

        assert!(catalog.manifest().tools.is_empty());
        let rows = snapshot_rows(&catalog).await;
        assert_eq!(
            state_of(&rows, "agent-a", "nession_claude_get_transcript"),
            McpToolCapabilityState::Retired
        );
        let error = catalog
            .call("agent-a", "nession_claude_get_transcript", arguments())
            .await
            .expect_err("retired tool");
        assert_eq!(error.kind, ToolErrorKind::Unsupported);
        assert_eq!(error.reason.as_deref(), Some("tool_retired"));
    }

    #[tokio::test]
    async fn an_unapproved_name_is_never_published_or_routed() {
        let catalog = catalog().await;
        install(&catalog, "agent-a", tool_manifest(named("fixture_echo"))).await;

        assert!(catalog.manifest().tools.is_empty());
        let rows = snapshot_rows(&catalog).await;
        assert_eq!(
            state_of(&rows, "agent-a", "fixture_echo"),
            McpToolCapabilityState::Unapproved
        );
        let error = catalog
            .call("agent-a", "fixture_echo", arguments())
            .await
            .expect_err("unapproved tool");
        assert_eq!(error.kind, ToolErrorKind::Unsupported);
        assert_eq!(error.reason.as_deref(), Some("tool_not_approved"));
    }

    #[tokio::test]
    async fn a_caller_expecting_a_different_contract_is_refused_before_dispatch() {
        let catalog = catalog().await;
        let error = catalog
            .call_with_contract(
                "agent-a",
                STATUS,
                Some("sha256:not-this-contract"),
                arguments(),
            )
            .await
            .expect_err("caller contract mismatch");
        assert_eq!(error.kind, ToolErrorKind::Unsupported);
        assert_eq!(error.reason.as_deref(), Some("tool_contract_incompatible"));
    }

    #[tokio::test]
    async fn a_caller_naming_the_approved_contract_reaches_target_evaluation() {
        let catalog = catalog().await;
        register_agent(&catalog, "agent-a", "1.1.0").await;
        let approved = canonical()
            .tool(STATUS)
            .expect("approved")
            .fingerprint
            .clone();
        let error = catalog
            .call_with_contract("agent-a", STATUS, Some(&approved), arguments())
            .await
            .expect_err("no target manifest");
        assert_eq!(error.reason.as_deref(), Some("manifest_unvalidated"));
    }

    #[tokio::test]
    async fn a_superseded_generation_cannot_replace_a_newer_capability_fact() {
        let catalog = catalog().await;
        let stale = next_generation(&catalog);
        let fresh = next_generation(&catalog);
        install_at(&catalog, "agent-a", fresh, tool_manifest(approved(STATUS))).await;
        install_at(&catalog, "agent-a", stale, tool_manifest(changed(STATUS))).await;

        let rows = snapshot_rows(&catalog).await;
        assert_eq!(
            state_of(&rows, "agent-a", STATUS),
            McpToolCapabilityState::Compatible,
            "an older connection must not overwrite a newer capability fact"
        );
        assert_eq!(catalog.manifest().tools, vec![approved(STATUS)]);
    }

    #[tokio::test]
    async fn a_capability_change_advances_the_snapshot_revision_but_a_reconnect_does_not() {
        let catalog = catalog().await;
        let (_, empty) = catalog.capability_snapshot().await.expect("snapshot");
        install(&catalog, "agent-a", tool_manifest(approved(STATUS))).await;
        let (_, compatible) = catalog.capability_snapshot().await.expect("snapshot");
        assert_ne!(empty, compatible, "a new capability fact is a new revision");

        install(&catalog, "agent-a", tool_manifest(approved(STATUS))).await;
        let (_, reconnected) = catalog.capability_snapshot().await.expect("snapshot");
        assert_eq!(
            compatible, reconnected,
            "an identical reconnect does not advance the capability revision"
        );

        install(&catalog, "agent-a", tool_manifest(changed(STATUS))).await;
        let (_, changed) = catalog.capability_snapshot().await.expect("snapshot");
        assert_ne!(
            reconnected, changed,
            "a contract change is visible to a cursor-bound reader"
        );
    }

    #[tokio::test]
    async fn a_registered_agent_without_a_manifest_is_reported_as_unadvertised() {
        let catalog = catalog().await;
        register_agent(&catalog, "agent-idle", "1.1.0").await;
        install(&catalog, "agent-a", tool_manifest(approved(STATUS))).await;

        let rows = snapshot_rows(&catalog).await;
        let idle = row_of(&rows, "agent-idle");
        assert!(!idle.manifest_valid);
        assert_eq!(idle.software_version.as_deref(), Some("1.1.0"));
        assert_eq!(idle.tools.len(), canonical().tools().count());
        assert!(idle
            .tools
            .iter()
            .all(|tool| tool.state == McpToolCapabilityState::NotAdvertised));
        // The registered-but-silent Agent does not stop the one that routes.
        assert_eq!(
            state_of(&rows, "agent-a", STATUS),
            McpToolCapabilityState::Compatible
        );
    }

    // ── release-pinned mixed-version matrix (`#4825`) ───────────────────────

    /// The real `server.agent.register` manifest captured from the released
    /// v1.1.0 Agent with its `[mcp]` host enabled. The checksum and capture
    /// method are pinned beside it; this is evidence, not a reconstruction.
    const V110_MANIFEST: &str =
        include_str!("../../tests/fixtures/claude-1.1.0-mcp-tool-manifest.json");
    const V110_PROVENANCE: &str =
        include_str!("../../tests/fixtures/claude-1.1.0-mcp-tool-manifest.provenance.json");

    fn v110_manifest() -> McpToolManifest {
        serde_json::from_str(V110_MANIFEST).expect("release-pinned v1.1.0 manifest")
    }

    /// The v1.2.0 Agent's advertisement: every current public Claude Tool.
    fn v120_manifest() -> McpToolManifest {
        McpToolManifest::new(
            [
                "nession_claude_status",
                "nession_claude_enter",
                "nession_claude_submit",
                "nession_claude_list_conversations",
                "nession_claude_get_conversation",
            ]
            .into_iter()
            .map(approved)
            .collect(),
        )
    }

    fn public_names(catalog: &ExtensionToolCatalog) -> Vec<String> {
        catalog
            .manifest()
            .tools
            .into_iter()
            .map(|tool| tool.name)
            .collect()
    }

    #[tokio::test]
    async fn the_release_pinned_v1_1_0_manifest_is_the_captured_artifact_payload() {
        let provenance: Value = serde_json::from_str(V110_PROVENANCE).expect("provenance");
        assert_eq!(
            provenance["release"],
            "https://github.com/BestNathan/nession/releases/tag/v1.1.0"
        );
        assert_eq!(provenance["asset"], "nession-1.1.0-darwin-arm64.tar.gz");
        assert_eq!(
            provenance["sha256"].as_str().expect("sha256").len(),
            64,
            "the fixture pins a full artifact digest"
        );

        let expected: Vec<String> = provenance["tool_names"]
            .as_array()
            .expect("tool_names")
            .iter()
            .map(|name| name.as_str().expect("tool name").to_string())
            .collect();
        let captured: Vec<String> = v110_manifest()
            .tools
            .iter()
            .map(|tool| tool.name.clone())
            .collect();
        assert_eq!(captured, expected);
    }

    #[tokio::test]
    async fn the_release_pinned_v1_1_0_target_serves_unchanged_tools_and_refuses_changed_ones() {
        let catalog = catalog().await;
        install(&catalog, "agent-old", v110_manifest()).await;
        let rows = snapshot_rows(&catalog).await;

        for tool in [
            "nession_claude_status",
            "nession_claude_enter",
            "nession_claude_submit",
        ] {
            assert_eq!(
                state_of(&rows, "agent-old", tool),
                McpToolCapabilityState::Compatible,
                "unchanged contract `{tool}` must stay compatible with the release target"
            );
        }
        for tool in [
            "nession_claude_list_conversations",
            "nession_claude_get_conversation",
        ] {
            assert_eq!(
                state_of(&rows, "agent-old", tool),
                McpToolCapabilityState::Incompatible,
                "changed contract `{tool}` must not be routed to the release target"
            );
        }
        assert_eq!(
            state_of(&rows, "agent-old", "nession_claude_get_transcript"),
            McpToolCapabilityState::Retired
        );

        // An unchanged Tool passes target evaluation and reaches the liveness
        // check; this registry has no registered Agent.
        let error = catalog
            .call("agent-old", STATUS, arguments())
            .await
            .expect_err("no registered Agent");
        assert_eq!(error.kind, ToolErrorKind::Unavailable);
        assert_eq!(error.reason.as_deref(), Some("agent_unknown"));

        // A changed Tool is refused at the target capability, before input
        // validation and before any dispatch. Empty arguments prove the
        // refusal is not an argument error.
        for tool in [
            "nession_claude_list_conversations",
            "nession_claude_get_conversation",
        ] {
            let error = catalog
                .call("agent-old", tool, Map::new())
                .await
                .expect_err("changed target contract");
            assert_eq!(error.kind, ToolErrorKind::Unsupported, "{tool}");
            assert_eq!(
                error.reason.as_deref(),
                Some("tool_contract_incompatible"),
                "{tool}"
            );
        }

        // The retired name never reappears in the public catalog merely because
        // the old Agent still announces it.
        assert!(!public_names(&catalog).contains(&"nession_claude_get_transcript".to_string()));
        let error = catalog
            .call("agent-old", "nession_claude_get_transcript", Map::new())
            .await
            .expect_err("retired Tool");
        assert_eq!(error.reason.as_deref(), Some("tool_retired"));
    }

    #[tokio::test]
    async fn both_mixed_release_registration_orders_publish_one_catalog_and_evaluate_each_target() {
        let mut published: Option<Vec<McpToolDescriptor>> = None;
        for old_first in [true, false] {
            let catalog = catalog().await;
            if old_first {
                install(&catalog, "agent-old", v110_manifest()).await;
                install(&catalog, "agent-new", v120_manifest()).await;
            } else {
                install(&catalog, "agent-new", v120_manifest()).await;
                install(&catalog, "agent-old", v110_manifest()).await;
            }

            // The public catalog is the canonical one, identical in either
            // registration order and independent of which release supplied it.
            let tools = catalog.manifest().tools.clone();
            match &published {
                Some(first) => assert_eq!(
                    first, &tools,
                    "registration order changed the public catalog (old_first={old_first})"
                ),
                None => published = Some(tools.clone()),
            }
            let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
            assert!(names.contains(&"nession_claude_list_conversations"));
            assert!(!names.contains(&"nession_claude_get_transcript"));

            let rows = snapshot_rows(&catalog).await;
            for tool in [
                "nession_claude_status",
                "nession_claude_enter",
                "nession_claude_submit",
            ] {
                assert_eq!(
                    state_of(&rows, "agent-old", tool),
                    McpToolCapabilityState::Compatible,
                    "{tool}"
                );
                assert_eq!(
                    state_of(&rows, "agent-new", tool),
                    McpToolCapabilityState::Compatible,
                    "{tool}"
                );
            }
            for tool in [
                "nession_claude_list_conversations",
                "nession_claude_get_conversation",
            ] {
                assert_eq!(
                    state_of(&rows, "agent-old", tool),
                    McpToolCapabilityState::Incompatible,
                    "{tool}"
                );
                assert_eq!(
                    state_of(&rows, "agent-new", tool),
                    McpToolCapabilityState::Compatible,
                    "{tool}"
                );
            }

            // The changed Tool routes only to the compatible target; the old
            // target receives an explicit refusal.
            let error = catalog
                .call("agent-old", "nession_claude_list_conversations", Map::new())
                .await
                .expect_err("old target");
            assert_eq!(error.reason.as_deref(), Some("tool_contract_incompatible"));
            let error = catalog
                .call("agent-new", "nession_claude_list_conversations", Map::new())
                .await
                .expect_err("no registered Agent");
            assert_eq!(error.kind, ToolErrorKind::Unavailable);
            assert_eq!(error.reason.as_deref(), Some("agent_unknown"));
        }
    }

    #[tokio::test]
    async fn a_modern_caller_naming_the_approved_contract_is_refused_by_the_old_target() {
        let catalog = catalog().await;
        install(&catalog, "agent-old", v110_manifest()).await;
        let fingerprint = canonical()
            .tool("nession_claude_list_conversations")
            .expect("approved Tool")
            .fingerprint
            .clone();
        let error = catalog
            .call_with_contract(
                "agent-old",
                "nession_claude_list_conversations",
                Some(&fingerprint),
                Map::new(),
            )
            .await
            .expect_err("old target cannot serve the approved contract");
        assert_eq!(error.kind, ToolErrorKind::Unsupported);
        assert_eq!(error.reason.as_deref(), Some("tool_contract_incompatible"));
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
        McpToolManifest::with_skills(vec![approved(STATUS)], vec![announcement(bundle)])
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
        install(&catalog, "agent-a", manifest_with_skill(&bundle)).await;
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
        install(&catalog, "agent-a", manifest_with_skill(&bundle)).await;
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
        install(&catalog, "agent-a", manifest_with_skill(&advertised)).await;
        assert_eq!(published_roots(&catalog), vec!["nession".to_string()]);

        // Same identity and version, different bytes: also not proof.
        let conflicting = skill_bundle("nession-claude", "claude-code", "# other bytes\n");
        let catalog = catalog_with_sources(vec![skill_bundle(
            "nession-claude",
            "claude-code",
            "# guide\n",
        )])
        .await;
        install(&catalog, "agent-a", manifest_with_skill(&conflicting)).await;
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
        install(&catalog, "agent-a", tool_manifest(approved(STATUS))).await;
        assert_eq!(catalog.manifest().skills, Vec::new());
        assert_eq!(published_roots(&catalog), vec!["nession".to_string()]);
        assert_eq!(catalog.manifest().tools.len(), 1);
    }

    #[tokio::test]
    async fn two_agents_advertising_one_bundle_publish_one_skill() {
        let bundle = skill_bundle("nession-claude", "claude-code", "# guide\n");
        let catalog = catalog_with_sources(vec![bundle.clone()]).await;
        install(&catalog, "agent-a", manifest_with_skill(&bundle)).await;
        install(&catalog, "agent-b", manifest_with_skill(&bundle)).await;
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
        install(&catalog, "agent-b", manifest_with_skill(&bundle)).await;
        assert_eq!(catalog.catalog().revision(), revision);
    }

    #[tokio::test]
    async fn a_contested_skill_root_withholds_only_that_skill() {
        let first = skill_bundle("nession-claude", "claude-code", "# one\n");
        let second = skill_bundle("nession-claude", "claude-code", "# two\n");
        let catalog = catalog_with_sources(vec![first.clone(), second.clone()]).await;
        install(&catalog, "agent-a", manifest_with_skill(&first)).await;
        // A Skill disagreement is not a reason to refuse an Agent: the second
        // manifest is accepted and its Tools keep working (#4768).
        install(&catalog, "agent-b", manifest_with_skill(&second)).await;

        // Both Agents advertise the same Tool contract, so it merges to one
        // definition and stays routable.
        assert_eq!(catalog.manifest().tools.len(), 1);
        // The contested root publishes neither version...
        let snapshot = catalog.catalog().snapshot();
        assert!(
            snapshot.skills().package("nession-claude").is_none(),
            "a contested root must not publish an arbitrary winner"
        );
        assert_eq!(
            snapshot
                .skills()
                .exclusions()
                .iter()
                .map(|exclusion| exclusion.root_name.as_str())
                .collect::<Vec<_>>(),
            vec!["nession-claude"],
            "the withheld root is observable"
        );
        // ...and both announcements are stored, so a later re-registration or
        // uninstall is resolved from the full set rather than a refusal.
        let stored = catalog.shared.targets();
        assert_eq!(
            stored.keys().cloned().collect::<Vec<_>>(),
            vec!["agent-a".to_string(), "agent-b".to_string()]
        );
    }

    #[tokio::test]
    async fn a_changed_tool_contract_is_isolated_to_its_agent() {
        // Agent B advertises one approved name under a changed contract while it
        // also announces different Skill bytes. Neither disagreement refuses
        // Agent B: the Tool row is incompatible for B only, and the contested
        // Skill root is withheld rather than assigned a winner.
        let catalog = catalog_with_sources(vec![]).await;
        install(
            &catalog,
            "agent-a",
            manifest_with_skill(&skill_bundle("nession-claude", "claude-code", "# one\n")),
        )
        .await;
        install(
            &catalog,
            "agent-b",
            McpToolManifest::with_skills(
                vec![changed(STATUS)],
                vec![announcement(&skill_bundle(
                    "nession-claude",
                    "claude-code",
                    "# two\n",
                ))],
            ),
        )
        .await;

        assert_eq!(catalog.manifest().tools, vec![approved(STATUS)]);
        let rows = snapshot_rows(&catalog).await;
        assert_eq!(
            state_of(&rows, "agent-a", STATUS),
            McpToolCapabilityState::Compatible
        );
        assert_eq!(
            state_of(&rows, "agent-b", STATUS),
            McpToolCapabilityState::Incompatible
        );
        let error = catalog
            .call("agent-b", STATUS, arguments())
            .await
            .expect_err("agent B's changed contract");
        assert_eq!(error.reason.as_deref(), Some("tool_contract_incompatible"));
    }

    #[tokio::test]
    async fn an_authorized_uninstall_revokes_the_published_files_immediately() {
        let bundle = skill_bundle("nession-claude", "claude-code", "# guide\n");
        let catalog = catalog_with_sources(vec![bundle.clone()]).await;
        install(&catalog, "agent-a", manifest_with_skill(&bundle)).await;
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

        catalog.clear_manifest("agent-a").expect("uninstalled");
        let snapshot = catalog.catalog().snapshot();
        assert_eq!(published_roots(&catalog), vec!["nession".to_string()]);
        assert!(
            snapshot.skills().package_for_uri(&published).is_none(),
            "a revoked bundle is not retained as the last valid generation"
        );

        // Re-registration publishes it again, from the same proven bytes.
        install(&catalog, "agent-a", manifest_with_skill(&bundle)).await;
        assert_eq!(published_roots(&catalog), ["nession-claude", "nession"]);
    }

    #[tokio::test]
    async fn a_completed_transfer_for_a_removed_claim_is_discarded() {
        // The unit-level form of "late bytes never resurrect a revoked Skill":
        // the package is already verified and cached, but its claim is gone when
        // the completion is applied, so it is dropped instead of published.
        let bundle = skill_bundle("nession-claude", "claude-code", "# guide\n");
        let catalog = catalog_with_sources(vec![]).await;
        let key = crate::server::skill_distribution::SkillClaimKey {
            owner_id: "claude-code".to_string(),
            root_name: "nession-claude".to_string(),
            owner_version: "1.1.0".to_string(),
            content_digest: bundle.validate().expect("bundle").content_digest(),
        };
        // Verify-and-cache, then apply the completion with no claim.
        let package = Arc::new(bundle.validate().expect("bundle"));
        catalog
            .shared
            .skills
            .finish_fetch(&key, Arc::clone(&package));
        catalog.shared.republish_for(&key);

        assert!(
            catalog
                .catalog()
                .snapshot()
                .skills()
                .package("nession-claude")
                .is_none(),
            "a transfer whose claim was removed must not be published"
        );
        assert!(
            catalog.shared.skills.package(&key).is_none(),
            "the fenced completion drops the cached bytes too"
        );
    }

    #[tokio::test]
    async fn a_cached_package_is_served_only_while_a_registration_claims_it() {
        let bundle = skill_bundle("nession-claude", "claude-code", "# guide\n");
        let catalog = catalog().await;
        let key = crate::server::skill_distribution::SkillClaimKey {
            owner_id: "claude-code".to_string(),
            root_name: "nession-claude".to_string(),
            owner_version: "1.1.0".to_string(),
            content_digest: bundle.validate().expect("bundle").content_digest(),
        };
        let request = McpSkillGetPayload {
            owner_id: key.owner_id.clone(),
            root_name: key.root_name.clone(),
            owner_version: key.owner_version.clone(),
            content_digest: key.content_digest.clone(),
        };
        install(&catalog, "agent-a", manifest_with_skill(&bundle)).await;
        let package = Arc::new(bundle.validate().expect("bundle"));
        catalog
            .shared
            .skills
            .finish_fetch(&key, Arc::clone(&package));
        let delivered = catalog.skill_package(&request).await;
        assert!(delivered.success, "a claimed cached package is served");

        // Revocation removes the claim and the cached bytes...
        catalog.clear_manifest("agent-a").expect("uninstall");
        assert!(catalog.shared.skills.package(&key).is_none());
        // ...and even a completion that re-caches the exact bytes must not make
        // them servable again: the store is not a source of truth of its own.
        catalog.shared.skills.finish_fetch(&key, package);
        let refused = catalog.skill_package(&request).await;
        assert!(!refused.success);
        assert_eq!(
            refused.error.expect("a named refusal").kind,
            "not_found",
            "an unclaimed identity is never answered from the cache"
        );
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

    #[test]
    fn target_capability_status_distinguishes_unreadable_from_validated() {
        let broker = CommandBroker::new();
        let invalid = TargetCapability {
            generation: broker.new_connection_generation(),
            software_version: Some("1.5.1".to_string()),
            manifest_valid: false,
            manifest: None,
            tools: BTreeMap::new(),
        };
        assert!(matches!(
            invalid.status(),
            AgentMcpCapabilityStatus::ManifestUnreadableOrIncompatible {
                manifest_valid: false,
                ..
            }
        ));

        let mut valid_tools = BTreeMap::new();
        valid_tools.insert(
            "nession_claude_status".to_string(),
            McpToolCapability {
                name: "nession_claude_status".to_string(),
                state: McpToolCapabilityState::Compatible,
                reason: None,
                contract: None,
            },
        );
        let valid = TargetCapability {
            generation: broker.new_connection_generation(),
            software_version: Some("1.5.1".to_string()),
            manifest_valid: true,
            manifest: None,
            tools: valid_tools,
        };
        assert!(matches!(
            valid.status(),
            AgentMcpCapabilityStatus::ManifestValidated {
                total_tools: 1,
                compatible_tools: 1,
                ..
            }
        ));
    }
}
