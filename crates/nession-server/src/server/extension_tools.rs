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

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use nession_mcp::provider::{McpToolContribution, McpToolProvider, ToolProviderError};
use nession_mcp::skills::{
    McpSkillContribution, McpSkillPackage, SkillPackageError, MAX_TRANSFER_BYTES,
};
use nession_mcp::{CatalogError, McpCatalog, ToolError, ToolErrorKind};
use nession_protocol::contracts::mcp::v1::{
    McpSkillGetPayload, McpSkillPackageReply, McpToolCallReply, McpToolDescriptor, McpToolManifest,
};
use serde_json::{Map, Value};
use tokio::time::timeout;
use tracing::{info, warn};

use crate::registry::{AgentRegistry, AgentStatus};
use crate::server::command_broker::CommandBroker;
use crate::server::skill_distribution::{
    acquire_claim, package_payload, SkillClaim, SkillClaimKey, SkillClaimSize, SkillStore,
};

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
    /// The composed catalog rejected the candidate.
    #[error(transparent)]
    Catalog(#[from] CatalogError),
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
    broker: Arc<CommandBroker>,
    manifests: Arc<RwLock<BTreeMap<String, McpToolManifest>>>,
    skill_sources: Arc<Vec<ProvenSkillSource>>,
    skills: Arc<SkillStore>,
    update: Arc<Mutex<()>>,
    notifier: Arc<Mutex<Option<ChangeNotifier>>>,
}

impl CatalogShared {
    fn manifests(&self) -> BTreeMap<String, McpToolManifest> {
        match self.manifests.read() {
            Ok(manifests) => manifests.clone(),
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
        manifests: &BTreeMap<String, McpToolManifest>,
    ) -> BTreeMap<SkillClaimKey, SkillClaim> {
        let mut claims: BTreeMap<SkillClaimKey, SkillClaim> = BTreeMap::new();
        for (agent, manifest) in manifests {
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

    /// Build this generation's providers: routed Tools plus every Skill this
    /// host can actually serve right now.
    ///
    /// A Skill enters the generation only when its exact announced bytes are
    /// available — from this host's own build or from a verified cached
    /// transfer. A pending or failed transfer contributes nothing, so an
    /// unreadable Skill is never advertised.
    fn providers(
        &self,
        manifests: &BTreeMap<String, McpToolManifest>,
        claims: &BTreeMap<SkillClaimKey, SkillClaim>,
    ) -> Vec<Arc<dyn McpToolProvider>> {
        let mut providers: Vec<Arc<dyn McpToolProvider>> = vec![Arc::new(CandidateProvider {
            manifests: manifests.clone(),
        })];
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
    fn publish(&self, manifests: &BTreeMap<String, McpToolManifest>) -> Result<(), CatalogError> {
        let claims = self.claims(manifests);
        self.catalog
            .reconfigure(&self.providers(manifests, &claims))?;
        let keys: BTreeSet<SkillClaimKey> = claims.keys().cloned().collect();
        let revoked = self.skills.retain(&keys);
        if revoked > 0 {
            info!(
                revoked,
                "MCP revoked cached Skill packages no current registration claims"
            );
        }
        self.notify();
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
        let manifests = self.manifests();
        let claims = self.claims(&manifests);
        if !claims.contains_key(key) {
            let keys: BTreeSet<SkillClaimKey> = claims.keys().cloned().collect();
            self.skills.retain(&keys);
            info!(
                skill = %key.describe(),
                "MCP discarded a completed Skill transfer no registration claims any more"
            );
            return;
        }
        if let Err(error) = self.publish(&manifests) {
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
        Self::with_skill_sources(agent_registry, broker, Vec::new())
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
                broker,
                manifests: Arc::new(RwLock::new(BTreeMap::new())),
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

    /// Install (`Some`) or clear (`None`) one Agent's advertised manifest.
    ///
    /// A Tool contract conflict still refuses the candidate, exactly as before.
    /// A Skill claim conflict does **not**: it is a publication outcome resolved
    /// per root by the shared catalog policy, so compatible Tools from both
    /// Agents keep working while the contested Skill is withheld with a
    /// diagnostic (`#4768`).
    ///
    /// The generation is published from the bytes that are already verified;
    /// any announced package that is not cached yet is fetched asynchronously
    /// and published when it completes, without ever blocking this call on
    /// network IO.
    pub fn set_manifest(
        &self,
        agent_id: &str,
        manifest: Option<McpToolManifest>,
    ) -> Result<(), ManifestError> {
        let update = self.shared.lock_update();
        let mut candidate = self.shared.manifests();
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
        // event: the generation and its revision stay put. It is still a retry
        // opportunity for a package whose earlier transfer was abandoned, so
        // pending claims are scheduled exactly as on a real change.
        if candidate == current {
            let claims = self.shared.claims(&candidate);
            let pending = self.pending_claims(&claims);
            drop(update);
            self.spawn_fetches(pending);
            return Ok(());
        }
        validate_candidate(&candidate, agent_id)?;
        self.shared
            .publish(&candidate)
            .map_err(ManifestError::Catalog)?;
        match self.shared.manifests.write() {
            Ok(mut manifests) => *manifests = candidate.clone(),
            Err(poisoned) => *poisoned.into_inner() = candidate.clone(),
        }
        let claims = self.shared.claims(&candidate);
        let pending = self.pending_claims(&claims);
        drop(update);
        self.spawn_fetches(pending);
        Ok(())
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
        let claims = self.shared.claims(&self.shared.manifests());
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
                let current = self.shared.claims(&self.shared.manifests());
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
        let manifest = match self.shared.manifests.read() {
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

/// Reject a Tool name whose contract differs from another Agent's.
///
/// Skill claims are deliberately not validated here: a conflicting Skill root is
/// a publication outcome that withholds only that root while every compatible
/// Tool keeps working (`#4768`), not a reason to refuse an Agent's whole
/// capability set.
fn validate_candidate(
    candidate: &BTreeMap<String, McpToolManifest>,
    installing: &str,
) -> Result<(), ManifestError> {
    let mut seen: BTreeMap<String, (String, McpToolDescriptor)> = BTreeMap::new();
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
    use nession_protocol::contracts::mcp::v1::McpSkillAnnouncement;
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
    async fn a_contested_skill_root_withholds_only_that_skill() {
        let first = skill_bundle("nession-claude", "claude-code", "# one\n");
        let second = skill_bundle("nession-claude", "claude-code", "# two\n");
        let catalog = catalog_with_sources(vec![first.clone(), second.clone()]).await;
        catalog
            .set_manifest("agent-a", Some(manifest_with_skill(&first)))
            .expect("first announcement");
        // A Skill disagreement is not a reason to refuse an Agent: the second
        // manifest is accepted and its Tools keep working (#4768).
        catalog
            .set_manifest("agent-b", Some(manifest_with_skill(&second)))
            .expect("second announcement accepted");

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
        let stored = catalog.shared.manifests.read().expect("manifests readable");
        assert_eq!(
            stored.keys().cloned().collect::<Vec<_>>(),
            vec!["agent-a".to_string(), "agent-b".to_string()]
        );
    }

    #[tokio::test]
    async fn a_conflicting_skill_claim_never_refuses_compatible_tools() {
        // The Tool contracts differ, which is the *Tool* conflict rule and still
        // refuses the candidate.
        let mut different = descriptor("fixture_echo", "claude-code", "different");
        different.input_schema = json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["agent_id", "other"],
            "properties": {
                "agent_id": { "type": "string" },
                "other": { "type": "string" }
            }
        });
        let catalog = catalog_with_sources(vec![]).await;
        catalog
            .set_manifest(
                "agent-a",
                Some(manifest_with_skill(&skill_bundle(
                    "nession-claude",
                    "claude-code",
                    "# one\n",
                ))),
            )
            .expect("first manifest");
        let error = catalog
            .set_manifest(
                "agent-b",
                Some(McpToolManifest::with_skills(
                    vec![different],
                    vec![announcement(&skill_bundle(
                        "nession-claude",
                        "claude-code",
                        "# two\n",
                    ))],
                )),
            )
            .expect_err("a Tool contract conflict still refuses the candidate");
        assert!(matches!(error, ManifestError::Conflict { .. }));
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
        catalog
            .set_manifest("agent-a", Some(manifest_with_skill(&bundle)))
            .expect("manifest installed");
        let package = Arc::new(bundle.validate().expect("bundle"));
        catalog
            .shared
            .skills
            .finish_fetch(&key, Arc::clone(&package));
        let delivered = catalog.skill_package(&request).await;
        assert!(delivered.success, "a claimed cached package is served");

        // Revocation removes the claim and the cached bytes...
        catalog.set_manifest("agent-a", None).expect("uninstall");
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
}
