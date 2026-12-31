//! The composed MCP Tool catalog (`#3778`).
//!
//! The baseline Tools and every Extension contribution form **one immutable
//! generation**. A generation is built in full — each provider is asked for
//! its Tools, every name is checked for a single semantic owner, and the
//! combined list is validated by [`ToolRegistry::build`] — before it becomes
//! visible. A successful explicit reconfiguration atomically swaps in the new
//! generation and advances its monotonic revision; a rejected update leaves
//! the previous generation exactly as it was.
//!
//! [`McpCatalog::snapshot`] is the only read path. The service takes one
//! snapshot per request, so `tools/list` and `tools/call` never re-enumerate a
//! provider and one request cannot observe a half-composed catalog. An
//! in-flight call keeps executing the generation it started on while a later
//! request sees the swapped one.
//!
//! Reconfiguration is explicit and host-owned: extension install/enable/
//! disable/reconfigure or a capability-manifest update. Live runtime state —
//! a Session being created, an Extension switching between idle and busy, a
//! temporary disconnect — is not a catalog event.
//!
//! ## Product Skills in the same generation (`#4579`)
//!
//! A generation carries the published product Skills alongside its Tools, so one
//! snapshot answers `tools/list`, `skills/list` and `resources/read` from the same
//! immutable state and a revision never mixes two generations. The core bundle is
//! part of the baseline — every host always publishes `nession` — and each
//! provider may declare at most one more. An invalid bundle rejects the whole
//! candidate exactly like an invalid Tool does; a contested root publishes nothing
//! and is recorded as an exclusion rather than silently dropped.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use nession_protocol::contracts::mcp::v1::{
    McpSkillAnnouncement, McpToolDescriptor, McpToolManifest, McpToolRouting,
};
use rmcp::model::Tool;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tracing::warn;

use crate::canonical::{
    canonical_json, declares_agent_id, missing_routing_envelope, normalize_schema,
};

use crate::error::ToolError;
use crate::provider::McpToolProvider;
use crate::registry::{RegistryError, ToolRegistry};
use crate::skill_assets;
use crate::skills::{compose, McpSkillCatalog};
use crate::tool::{ToolContext, ToolHandler};

/// The owner label for the Tools every host advertises.
const BASELINE_OWNER: &str = "the baseline catalog";

/// One candidate generation's handlers and their advertised contracts.
type Collected = (Vec<Arc<dyn ToolHandler>>, Vec<McpToolDescriptor>);

/// The first generation a catalog publishes.
const FIRST_REVISION: u64 = 1;

/// Why a catalog generation could not be built.
#[derive(Debug, Clone, thiserror::Error)]
pub enum CatalogError {
    /// A provider could not enumerate its contributions.
    #[error("MCP Tool provider `{provider}` could not contribute its Tools: {message}")]
    Provider {
        /// The provider's stable identity.
        provider: String,
        /// Why it refused.
        message: String,
    },
    /// Two owners claim the same MCP Tool name.
    #[error(
        "MCP Tool `{name}` is claimed by multiple owners ({owners}); one Tool name must have one \
         semantic owner"
    )]
    NameConflict {
        /// The contested Tool name.
        name: String,
        /// The owners that claim it, in composition order.
        owners: String,
    },
    /// The combined list violates the Tool contract.
    #[error(transparent)]
    Registry(#[from] RegistryError),
    /// A contributed Tool cannot be routed to its owning Agent.
    #[error(
        "MCP Tool `{name}` from provider `{provider}` must declare a top-level `agent_id` \
         string argument (required for a per-Agent Tool, optional for a resource read); a \
         contributed call always names the Agent it executes on"
    )]
    MissingRoutingField {
        /// The contributed Tool name.
        name: String,
        /// The provider that contributes it.
        provider: String,
    },
    /// A resource-routed Tool's output contract cannot carry the routing
    /// envelope (state/candidates/coverage or the list fields).
    #[error(
        "MCP Tool `{name}` from provider `{provider}` declares routing {routing:?} but its \
         output schema cannot carry the routing envelope field `{field}`; the routing host \
         would emit a value outside the advertised contract"
    )]
    MissingRoutingEnvelope {
        /// The contributed Tool name.
        name: String,
        /// The provider that contributes it.
        provider: String,
        /// The routing mode that requires the field.
        routing: McpToolRouting,
        /// The missing envelope field.
        field: &'static str,
    },
    /// A contribution's advertised contract and its handler disagree.
    #[error(
        "MCP Tool `{name}` from provider `{provider}` has a handler and an advertised contract \
         that disagree on {field}; one Tool has one typed source"
    )]
    ContributionMismatch {
        /// The contributed Tool name.
        name: String,
        /// The provider that contributes it.
        provider: String,
        /// Which part disagrees (`name`, `description`, `input schema` or
        /// `output schema`).
        field: &'static str,
    },
    /// A received manifest uses a contract version this build cannot validate.
    #[error("MCP Tool manifest version {0} is not supported by this host")]
    UnsupportedManifest(u32),
    /// A provider could not declare its product Skill (`#4579`).
    #[error("MCP provider `{provider}` could not contribute its product Skill: {source}")]
    SkillProvider {
        /// The provider's stable identity.
        provider: String,
        /// Why its bundle is not publishable.
        source: crate::skills::SkillPackageError,
    },
    /// The baseline core Skill bundle is not publishable in this build.
    #[error("the core product Skill is not publishable: {0}")]
    CoreSkill(crate::skills::SkillPackageError),
    /// A Skill is declared under an owner that is not the declaring provider.
    #[error(
        "MCP provider `{provider}` declares a Skill owned by `{owner_id}`; a Skill is bound to the \
         same stable owner as its Tools"
    )]
    SkillOwnerMismatch {
        /// The declaring provider.
        provider: String,
        /// The owner the bundle claims.
        owner_id: String,
    },
}

/// One immutable generation of the advertised Tool catalog.
pub struct CatalogSnapshot {
    revision: u64,
    fingerprint: String,
    registry: ToolRegistry,
    /// The Extension-contributed Tools in this generation, in composition
    /// order. Baseline Tools are not contributions: the Server already owns
    /// them.
    contributions: Vec<McpToolDescriptor>,
    /// The product Skills this generation publishes (`#4579`), already bound to
    /// the exact bytes they advertise.
    skills: McpSkillCatalog,
}

impl CatalogSnapshot {
    /// The generation number, starting at 1 and advancing on each successful
    /// explicit reconfiguration.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Content-addressed `sha256:` fingerprint over normalized tool names,
    /// schemas, lifecycle/deprecation metadata, and annotations (`#5677`).
    ///
    /// Deterministic across process restarts for identical catalogs and
    /// guaranteed to change whenever any advertised tool definition or
    /// deprecation state changes.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// The advertised `tools/list` definitions, in generation order.
    pub fn tools(&self) -> Vec<Tool> {
        self.registry.list()
    }

    /// The Extension contributions this generation advertises, exactly as
    /// another host must reproduce them.
    pub fn contributions(&self) -> &[McpToolDescriptor] {
        &self.contributions
    }

    /// The manifest an owning Agent advertises for this generation.
    ///
    /// The Skill announcements are derived from the same packaged bytes this
    /// generation serves, so an Agent cannot advertise a package that disagrees
    /// with what its own endpoint returns (`#4579`).
    pub fn manifest(&self) -> McpToolManifest {
        let skills = self
            .skills
            .packages()
            .iter()
            .filter(|package| package.owner_id() != crate::skill_assets::CORE_SKILL_OWNER)
            .map(|package| McpSkillAnnouncement {
                owner_id: package.owner_id().to_string(),
                owner_version: package.owner_version().to_string(),
                root_name: package.root_name().to_string(),
                content_digest: package.content_digest(),
                file_count: u32::try_from(package.file_count()).unwrap_or(u32::MAX),
                byte_size: package.byte_size(),
            })
            .collect();
        McpToolManifest::with_skills(self.contributions.clone(), skills)
    }

    /// The product Skills this generation publishes, and any declared root it
    /// withheld (`#4579`).
    ///
    /// This is the only Skill read path. The service takes one snapshot per
    /// request, so `skills/list`, `skills/get` and `resources/read` all answer
    /// from the same immutable bytes and a later reconfiguration cannot swap the
    /// content under a digest the client already saw.
    pub fn skills(&self) -> &McpSkillCatalog {
        &self.skills
    }

    /// Invoke one Tool from this generation.
    pub async fn call(
        &self,
        context: &ToolContext,
        name: &str,
        arguments: Option<Map<String, Value>>,
    ) -> Result<Value, ToolError> {
        self.registry.call(context, name, arguments).await
    }

    /// Invoke one Tool and keep its full reply, including native content.
    pub async fn call_reply(
        &self,
        context: &ToolContext,
        name: &str,
        arguments: Option<Map<String, Value>>,
    ) -> Result<crate::tool::ToolReply, ToolError> {
        self.registry.call_reply(context, name, arguments).await
    }
}

/// The host-owned catalog: the baseline Tools plus explicitly composed
/// Extension contributions.
pub struct McpCatalog {
    baseline: Vec<Arc<dyn ToolHandler>>,
    current: RwLock<Arc<CatalogSnapshot>>,
    /// Serializes reconfigurations so two explicit updates cannot build the
    /// same revision or interleave their swaps.
    update: Mutex<()>,
}

impl McpCatalog {
    /// A catalog with the baseline Tools only.
    pub fn baseline() -> Result<Self, CatalogError> {
        Self::with_providers(&[])
    }

    /// A catalog composed from the baseline Tools plus the given providers.
    ///
    /// The providers are enumerated exactly once, here. Their Tools follow the
    /// baseline in composition order.
    pub fn with_providers(providers: &[Arc<dyn McpToolProvider>]) -> Result<Self, CatalogError> {
        let baseline = crate::tools::baseline_handlers();
        let snapshot = build_snapshot(&baseline, providers, FIRST_REVISION)?;
        Ok(Self {
            baseline,
            current: RwLock::new(Arc::new(snapshot)),
            update: Mutex::new(()),
        })
    }

    /// A catalog that advertises another host's validated manifest and routes
    /// each contributed call to the Agent the caller names (`#3778`).
    ///
    /// Used by a standalone host after reading the Server's
    /// `server.mcp.tools.list`. The descriptors are kept verbatim so the Tool
    /// name and schemas are identical to the owning Agent's.
    pub fn from_manifest(manifest: &McpToolManifest) -> Result<Self, CatalogError> {
        Self::from_manifest_with_skills(manifest, &[])
    }

    /// The same advertised catalog, plus these already-verified Skill bundles.
    ///
    /// This is what a hosted Mode B (standalone) uses after fetching and
    /// verifying packages from its Server: the Tool descriptors are the routed
    /// manifest, and each bundle is carried by a [`crate::provider::SkillBundleProvider`].
    pub fn from_manifest_with_skill_bundles(
        manifest: &McpToolManifest,
        bundles: &[crate::skills::McpSkillContribution],
    ) -> Result<Self, CatalogError> {
        Self::with_providers(&Self::manifest_and_bundle_providers(manifest, bundles)?)
    }

    /// Swap in another host's manifest plus this host's verified Skill bundles.
    ///
    /// Ordered exactly like [`Self::from_manifest_with_skill_bundles`], so a
    /// refresh publishes the same shape the host started with.
    pub fn reconfigure_from_manifest(
        &self,
        manifest: &McpToolManifest,
        bundles: &[crate::skills::McpSkillContribution],
    ) -> Result<Arc<CatalogSnapshot>, CatalogError> {
        self.reconfigure(&Self::manifest_and_bundle_providers(manifest, bundles)?)
    }

    /// The routed Tool descriptors of `manifest` plus one provider per verified
    /// bundle, in the composition order both constructors above share.
    fn manifest_and_bundle_providers(
        manifest: &McpToolManifest,
        bundles: &[crate::skills::McpSkillContribution],
    ) -> Result<Vec<Arc<dyn McpToolProvider>>, CatalogError> {
        if !manifest.is_supported() {
            return Err(CatalogError::UnsupportedManifest(manifest.manifest_version));
        }
        let contributions = manifest
            .tools
            .iter()
            .cloned()
            .map(crate::provider::McpToolContribution::routed)
            .collect();
        let mut providers: Vec<Arc<dyn McpToolProvider>> = Vec::with_capacity(bundles.len() + 1);
        for bundle in bundles {
            providers.push(Arc::new(crate::provider::SkillBundleProvider::new(
                bundle.clone(),
            )));
        }
        providers.push(Arc::new(StaticProvider { contributions }));
        Ok(providers)
    }

    /// The same advertised catalog, plus the Skills this host owns locally.
    ///
    /// A host that routes another host's Tool manifest cannot receive a product
    /// Skill over the wire: the bundle is the owner's bytes, not a descriptor. It
    /// composes the same validated contribution from its **own** build instead,
    /// keyed by the registered owner identity and version, and declares it here.
    /// The providers in `skill_providers` contribute Skills only — their Tools
    /// are already in `manifest`.
    pub fn from_manifest_with_skills(
        manifest: &McpToolManifest,
        skill_providers: &[Arc<dyn McpToolProvider>],
    ) -> Result<Self, CatalogError> {
        if !manifest.is_supported() {
            return Err(CatalogError::UnsupportedManifest(manifest.manifest_version));
        }
        let contributions = manifest
            .tools
            .iter()
            .cloned()
            .map(crate::provider::McpToolContribution::routed)
            .collect();
        let mut providers: Vec<Arc<dyn McpToolProvider>> =
            Vec::with_capacity(skill_providers.len() + 1);
        providers.extend(skill_providers.iter().cloned());
        providers.push(Arc::new(StaticProvider { contributions }));
        Self::with_providers(&providers)
    }

    /// The current generation.
    pub fn snapshot(&self) -> Arc<CatalogSnapshot> {
        let current = match self.current.read() {
            Ok(current) => current,
            Err(poisoned) => poisoned.into_inner(),
        };
        Arc::clone(&current)
    }

    /// The current generation number.
    pub fn revision(&self) -> u64 {
        self.snapshot().revision()
    }

    /// The manifest an owning Agent advertises for the current generation.
    pub fn manifest(&self) -> McpToolManifest {
        self.snapshot().manifest()
    }

    /// Build and validate a candidate generation, then atomically swap it in.
    ///
    /// This is the **only** way the advertised catalog changes. Provider
    /// enumeration, duplicate-owner detection and schema validation all run
    /// on the candidate first; any failure returns the error and leaves the
    /// current generation untouched.
    pub fn reconfigure(
        &self,
        providers: &[Arc<dyn McpToolProvider>],
    ) -> Result<Arc<CatalogSnapshot>, CatalogError> {
        let _update = match self.update.lock() {
            Ok(update) => update,
            Err(poisoned) => poisoned.into_inner(),
        };
        let revision = self.snapshot().revision().saturating_add(1);
        let snapshot = Arc::new(build_snapshot(&self.baseline, providers, revision)?);
        let mut current = match self.current.write() {
            Ok(current) => current,
            Err(poisoned) => poisoned.into_inner(),
        };
        *current = Arc::clone(&snapshot);
        Ok(snapshot)
    }

    /// Rebuild exactly like [`Self::reconfigure`], but keep the current
    /// generation when nothing public changed.
    ///
    /// `#4825` split *capability evidence* from the *public catalog*: an Agent
    /// re-registration, a reconnect or a compatibility-only re-evaluation may
    /// update routing status without changing any advertised Tool or Skill.
    /// Such an update must not advance the revision, because a client treats a
    /// revision change as `tools/list_changed`. A real change still swaps
    /// atomically and advances the revision exactly once.
    pub fn reconfigure_if_changed(
        &self,
        providers: &[Arc<dyn McpToolProvider>],
    ) -> Result<Arc<CatalogSnapshot>, CatalogError> {
        let _update = match self.update.lock() {
            Ok(update) => update,
            Err(poisoned) => poisoned.into_inner(),
        };
        let current = self.snapshot();
        let revision = current.revision().saturating_add(1);
        let snapshot = Arc::new(build_snapshot(&self.baseline, providers, revision)?);
        if snapshot.fingerprint == current.fingerprint
            && snapshot.contributions == current.contributions
            && snapshot.skills == current.skills
        {
            return Ok(current);
        }
        let mut current = match self.current.write() {
            Ok(current) => current,
            Err(poisoned) => poisoned.into_inner(),
        };
        *current = Arc::clone(&snapshot);
        Ok(snapshot)
    }
}

fn build_snapshot(
    baseline: &[Arc<dyn ToolHandler>],
    providers: &[Arc<dyn McpToolProvider>],
    revision: u64,
) -> Result<CatalogSnapshot, CatalogError> {
    let (handlers, contributions) = collect_handlers(baseline, providers)?;
    let registry = ToolRegistry::build(handlers)?;
    let fingerprint = catalog_fingerprint(&registry);
    let skills = collect_skills(providers)?;
    Ok(CatalogSnapshot {
        revision,
        fingerprint,
        registry,
        contributions,
        skills,
    })
}

/// Compute a deterministic content-addressed `sha256:` fingerprint over every
/// advertised tool's name, normalized schemas, deprecation metadata, and
/// behavior annotations (`#5677`).
pub(crate) fn catalog_fingerprint(registry: &ToolRegistry) -> String {
    let mut tools = registry.list();
    tools.sort_by(|left, right| left.name.cmp(&right.name));
    let entries: Vec<Value> = tools
        .into_iter()
        .map(|tool| {
            let input_schema = normalize_schema(&Value::Object((*tool.input_schema).clone()));
            let output_schema = tool
                .output_schema
                .as_ref()
                .map(|schema| normalize_schema(&Value::Object((**schema).clone())))
                .unwrap_or(Value::Null);
            let deprecation = tool
                .meta
                .as_ref()
                .and_then(|meta| meta.0.get("nession/deprecation"))
                .cloned()
                .unwrap_or(Value::Null);
            let annotations = tool
                .annotations
                .as_ref()
                .and_then(|a| serde_json::to_value(a).ok())
                .unwrap_or(Value::Null);
            serde_json::json!({
                "name": tool.name,
                "input_schema": input_schema,
                "output_schema": output_schema,
                "deprecation": deprecation,
                "annotations": annotations,
            })
        })
        .collect();
    let canonical = canonical_json(&Value::Array(entries));
    let digest = Sha256::digest(canonical.as_bytes());
    format!("sha256:{digest:x}")
}

/// Bind this generation's product Skills (`#4579`).
///
/// The core bundle is always declared — it belongs to the baseline, not to a
/// provider — and each provider may declare at most one more, under its own
/// stable identity. Every bundle is validated before anything is published, so a
/// malformed bundle rejects the candidate generation rather than half-publishing
/// one. A contested root is an outcome, not an error: it is recorded so the
/// endpoint keeps the core bundle and every Tool and stays observable.
fn collect_skills(providers: &[Arc<dyn McpToolProvider>]) -> Result<McpSkillCatalog, CatalogError> {
    let mut declared = vec![skill_assets::core_contribution()];
    for provider in providers {
        let provider_name = provider.provider_name();
        let Some(contribution) =
            provider
                .skill()
                .map_err(|source| CatalogError::SkillProvider {
                    provider: provider_name.to_string(),
                    source,
                })?
        else {
            continue;
        };
        if contribution.owner_id != provider_name {
            return Err(CatalogError::SkillOwnerMismatch {
                provider: provider_name.to_string(),
                owner_id: contribution.owner_id,
            });
        }
        declared.push(contribution);
    }
    let catalog = compose(&declared).map_err(|source| CatalogError::SkillProvider {
        provider: "composed catalog".to_string(),
        source,
    })?;
    for exclusion in catalog.exclusions() {
        warn!(
            skill_root = %exclusion.root_name,
            owners = ?exclusion.owners,
            reason = exclusion.reason,
            "MCP withheld a conflicting product Skill from this generation"
        );
    }
    Ok(catalog)
}

/// A fixed set of already-validated contributions, used when a host adopts
/// another host's manifest.
struct StaticProvider {
    contributions: Vec<crate::provider::McpToolContribution>,
}

impl McpToolProvider for StaticProvider {
    fn provider_name(&self) -> &str {
        "routed manifest"
    }

    fn tools(&self) -> Result<Vec<Arc<dyn ToolHandler>>, crate::provider::ToolProviderError> {
        Ok(self
            .contributions
            .iter()
            .map(|contribution| Arc::clone(&contribution.handler))
            .collect())
    }

    fn contributions(
        &self,
    ) -> Result<Vec<crate::provider::McpToolContribution>, crate::provider::ToolProviderError> {
        Ok(self.contributions.clone())
    }
}

/// Gather the baseline and every provider contribution, enforcing one
/// semantic owner per Tool name before the Registry sees the list.
fn collect_handlers(
    baseline: &[Arc<dyn ToolHandler>],
    providers: &[Arc<dyn McpToolProvider>],
) -> Result<Collected, CatalogError> {
    let mut owners: HashMap<String, String> = HashMap::new();
    let mut handlers = Vec::new();
    let mut contributions = Vec::new();
    for handler in baseline {
        owners.insert(handler.name().to_string(), BASELINE_OWNER.to_string());
        handlers.push(Arc::clone(handler));
    }
    for provider in providers {
        let provider_name = provider.provider_name();
        let provided = provider
            .contributions()
            .map_err(|error| CatalogError::Provider {
                provider: provider_name.to_string(),
                message: error.to_string(),
            })?;
        for contribution in provided {
            let descriptor = contribution.descriptor;
            let name = descriptor.name.clone();
            if let Some(existing) = owners.get(&name) {
                return Err(CatalogError::NameConflict {
                    name,
                    owners: format!("{existing} and provider `{provider_name}`"),
                });
            }
            let handler_input =
                Value::Object(crate::contract_metadata::apply_input_contract_enrichment(
                    contribution.handler.name(),
                    crate::schema_normalize::normalize_input_schema(
                        contribution.handler.input_schema(),
                    ),
                ));
            let descriptor_input = descriptor
                .input_schema
                .as_object()
                .map(|m| {
                    Value::Object(crate::contract_metadata::apply_input_contract_enrichment(
                        &descriptor.name,
                        crate::schema_normalize::normalize_input_schema(m.clone()),
                    ))
                })
                .unwrap_or_else(|| descriptor.input_schema.clone());
            let handler_output = Value::Object(crate::schema_normalize::normalize_output_schema(
                contribution.handler.output_schema(),
            ));
            let descriptor_output = descriptor
                .output_schema
                .as_object()
                .map(|m| Value::Object(crate::schema_normalize::normalize_output_schema(m.clone())))
                .unwrap_or_else(|| descriptor.output_schema.clone());
            let mismatch = if contribution.handler.name() != descriptor.name {
                Some("name")
            } else if contribution.handler.description() != descriptor.description {
                Some("description")
            } else if handler_input != descriptor_input {
                Some("input schema")
            } else if handler_output != descriptor_output {
                Some("output schema")
            } else {
                None
            };
            if let Some(field) = mismatch {
                return Err(CatalogError::ContributionMismatch {
                    name,
                    provider: provider_name.to_string(),
                    field,
                });
            }
            if !declares_agent_id(
                &descriptor.input_schema,
                descriptor.routing == McpToolRouting::Agent,
            ) {
                return Err(CatalogError::MissingRoutingField {
                    name,
                    provider: provider_name.to_string(),
                });
            }
            if let Some(field) =
                missing_routing_envelope(&descriptor.output_schema, descriptor.routing)
            {
                return Err(CatalogError::MissingRoutingEnvelope {
                    name,
                    provider: provider_name.to_string(),
                    routing: descriptor.routing,
                    field,
                });
            }
            owners.insert(name, format!("provider `{provider_name}`"));
            contributions.push(descriptor);
            handlers.push(contribution.handler);
        }
    }
    Ok((handlers, contributions))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ToolErrorKind;
    use crate::provider::ToolProviderError;
    use crate::tool::{non_empty, parse_arguments, reply_value, schema_for};
    use async_trait::async_trait;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(serde::Serialize, schemars::JsonSchema)]
    struct EchoOutput {
        /// The message the Tool echoed.
        message: String,
        /// The provider that answered.
        provider: String,
    }

    #[derive(serde::Deserialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct EchoInput {
        /// The Agent this call names.
        agent_id: String,
        /// The message to echo.
        message: String,
    }

    struct EchoTool(&'static str);

    #[async_trait]
    impl ToolHandler for EchoTool {
        fn name(&self) -> &'static str {
            self.0
        }

        fn description(&self) -> &'static str {
            "echo one message"
        }

        fn input_schema(&self) -> Map<String, Value> {
            schema_for::<EchoInput>()
        }

        fn output_schema(&self) -> Map<String, Value> {
            schema_for::<EchoOutput>()
        }

        async fn call(
            &self,
            _context: &ToolContext,
            arguments: Map<String, Value>,
        ) -> Result<Value, ToolError> {
            let input = parse_arguments::<EchoInput>(arguments)?;
            non_empty(&input.agent_id, "agent_id")?;
            reply_value(&EchoOutput {
                message: input.message,
                provider: "fixture".to_string(),
            })
        }
    }

    /// A Tool that cannot name the Agent a routed call targets.
    struct UnroutableTool(&'static str);

    #[derive(serde::Deserialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct UnroutableInput {
        /// No owning-Agent field.
        message: String,
    }

    #[async_trait]
    impl ToolHandler for UnroutableTool {
        fn name(&self) -> &'static str {
            self.0
        }

        fn description(&self) -> &'static str {
            "unroutable"
        }

        fn input_schema(&self) -> Map<String, Value> {
            schema_for::<UnroutableInput>()
        }

        fn output_schema(&self) -> Map<String, Value> {
            schema_for::<EchoOutput>()
        }

        async fn call(
            &self,
            _context: &ToolContext,
            arguments: Map<String, Value>,
        ) -> Result<Value, ToolError> {
            let input = parse_arguments::<UnroutableInput>(arguments)?;
            Ok(json!({ "message": input.message, "provider": "fixture" }))
        }
    }

    /// A Tool with no output contract at all.
    struct UntypedTool(&'static str);

    #[async_trait]
    impl ToolHandler for UntypedTool {
        fn name(&self) -> &'static str {
            self.0
        }

        fn description(&self) -> &'static str {
            "untyped"
        }

        fn input_schema(&self) -> Map<String, Value> {
            schema_for::<EchoInput>()
        }

        fn output_schema(&self) -> Map<String, Value> {
            Map::new()
        }

        async fn call(
            &self,
            _context: &ToolContext,
            _arguments: Map<String, Value>,
        ) -> Result<Value, ToolError> {
            Ok(json!({}))
        }
    }

    /// A second owner's Tool that reuses a name with a different contract.
    struct DifferentContractTool(&'static str);

    #[derive(serde::Deserialize, schemars::JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct DifferentInput {
        /// The Agent this call names.
        agent_id: String,
        /// A different argument.
        other: String,
    }

    #[derive(serde::Serialize, schemars::JsonSchema)]
    struct DifferentOutput {
        /// A different result.
        different: bool,
    }

    #[async_trait]
    impl ToolHandler for DifferentContractTool {
        fn name(&self) -> &'static str {
            self.0
        }

        fn description(&self) -> &'static str {
            "same name, different contract"
        }

        fn input_schema(&self) -> Map<String, Value> {
            schema_for::<DifferentInput>()
        }

        fn output_schema(&self) -> Map<String, Value> {
            schema_for::<DifferentOutput>()
        }

        async fn call(
            &self,
            _context: &ToolContext,
            arguments: Map<String, Value>,
        ) -> Result<Value, ToolError> {
            let input = parse_arguments::<DifferentInput>(arguments)?;
            non_empty(&input.agent_id, "agent_id")?;
            Ok(json!({ "different": !input.other.is_empty() }))
        }
    }

    struct FixtureProvider {
        name: &'static str,
        tools: Vec<Arc<dyn ToolHandler>>,
        enumerations: AtomicUsize,
    }

    impl FixtureProvider {
        fn new(name: &'static str, tools: Vec<Arc<dyn ToolHandler>>) -> Arc<Self> {
            Arc::new(Self {
                name,
                tools,
                enumerations: AtomicUsize::new(0),
            })
        }

        fn enumerations(&self) -> usize {
            self.enumerations.load(Ordering::SeqCst)
        }
    }

    impl McpToolProvider for FixtureProvider {
        fn provider_name(&self) -> &str {
            self.name
        }

        fn tools(&self) -> Result<Vec<Arc<dyn ToolHandler>>, ToolProviderError> {
            self.enumerations.fetch_add(1, Ordering::SeqCst);
            Ok(self.tools.clone())
        }
    }

    struct FailingProvider;

    impl McpToolProvider for FailingProvider {
        fn provider_name(&self) -> &str {
            "failing"
        }

        fn tools(&self) -> Result<Vec<Arc<dyn ToolHandler>>, ToolProviderError> {
            Err(ToolProviderError::new("the Extension is not installed"))
        }
    }

    fn echo(name: &'static str) -> Arc<dyn ToolHandler> {
        Arc::new(EchoTool(name))
    }

    fn provider_of_one(name: &'static str, tool: &'static str) -> Arc<FixtureProvider> {
        FixtureProvider::new(name, vec![echo(tool)])
    }

    fn context() -> ToolContext {
        use crate::backend::{ClusterBackend, UnavailableClusterBackend, UnavailableNodeBackend};
        let cluster: Arc<dyn ClusterBackend> =
            Arc::new(UnavailableClusterBackend::new("no server"));
        ToolContext::new(cluster, Arc::new(UnavailableNodeBackend::new("no agent")))
    }

    fn names(snapshot: &CatalogSnapshot) -> Vec<String> {
        snapshot
            .tools()
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect()
    }

    #[test]
    fn the_baseline_generation_keeps_the_existing_tools_and_contracts() {
        let catalog = McpCatalog::baseline().expect("baseline catalog");
        let snapshot = catalog.snapshot();
        assert_eq!(snapshot.revision(), FIRST_REVISION);

        let baseline = crate::tools::registry().expect("baseline registry");
        let expected: Vec<Value> = baseline
            .list()
            .iter()
            .map(|tool| serde_json::to_value(tool).expect("serialized Tool"))
            .collect();
        let actual: Vec<Value> = snapshot
            .tools()
            .iter()
            .map(|tool| serde_json::to_value(tool).expect("serialized Tool"))
            .collect();
        assert_eq!(actual, expected, "the baseline catalog must not drift");
        assert_eq!(names(&snapshot), crate::tools::TOOL_NAMES);
    }

    #[test]
    fn a_provider_appends_its_typed_tools_after_the_baseline() {
        let provider = provider_of_one("fixtures", "fixture_echo");
        let catalog = McpCatalog::with_providers(&[provider.clone() as Arc<dyn McpToolProvider>])
            .expect("catalog");
        let snapshot = catalog.snapshot();

        let mut expected = crate::tools::TOOL_NAMES.to_vec();
        expected.push("fixture_echo");
        assert_eq!(names(&snapshot), expected);

        let tool = snapshot
            .tools()
            .into_iter()
            .find(|tool| tool.name == "fixture_echo")
            .expect("contributed Tool");
        assert_eq!(tool.description.as_deref(), Some("echo one message"));
        assert_eq!(tool.input_schema.get("type"), Some(&json!("object")));
        assert_eq!(
            tool.input_schema["properties"]["message"]["description"],
            "The message to echo."
        );
        let output = tool.output_schema.expect("typed output schema");
        assert_eq!(
            output["properties"]["provider"]["description"],
            "The provider that answered."
        );

        let manifest = snapshot.manifest();
        assert!(manifest.is_supported());
        assert_eq!(manifest.tools.len(), 1);
        let descriptor = &manifest.tools[0];
        assert_eq!(descriptor.name, "fixture_echo");
        assert_eq!(descriptor.provider, "fixtures");
        assert_eq!(descriptor.description, "echo one message");
        assert_eq!(descriptor.input_schema["type"], "object");
        assert_eq!(
            descriptor.output_schema["properties"]["provider"]["description"],
            "The provider that answered."
        );
        assert_eq!(provider.enumerations(), 1);
    }

    #[test]
    fn a_contributed_tool_must_name_its_owning_agent() {
        let provider = FixtureProvider::new(
            "fixtures",
            vec![Arc::new(UnroutableTool("fixture_unroutable")) as Arc<dyn ToolHandler>],
        );
        let error = match McpCatalog::with_providers(&[provider]) {
            Ok(_) => panic!("a Tool without agent_id cannot be routed"),
            Err(error) => error,
        };
        match error {
            CatalogError::MissingRoutingField { name, provider } => {
                assert_eq!(name, "fixture_unroutable");
                assert_eq!(provider, "fixtures");
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[tokio::test]
    async fn a_contributed_tool_validates_its_arguments_and_stable_reply() {
        let provider = provider_of_one("fixtures", "fixture_echo");
        let catalog = McpCatalog::with_providers(&[provider]).expect("catalog");
        let snapshot = catalog.snapshot();

        let reply = snapshot
            .call(
                &context(),
                "fixture_echo",
                Some(
                    json!({ "agent_id": "agent-a", "message": "hello" })
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
            .await
            .expect("reply");
        assert_eq!(reply, json!({ "message": "hello", "provider": "fixture" }));

        let refusal = snapshot
            .call(
                &context(),
                "fixture_echo",
                Some(
                    json!({ "agent_id": "agent-a", "wrong": "hello" })
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
            )
            .await;
        let error = refusal.expect_err("a contract mismatch must not execute");
        assert_eq!(error.kind, crate::error::ToolErrorKind::InvalidArgument);
    }

    #[test]
    fn a_provider_cannot_restore_a_retired_session_creation_name() {
        for name in [
            "nession_agent_create_session",
            "nession_claude_get_transcript",
        ] {
            let provider = provider_of_one("fixtures", name);
            assert!(McpCatalog::with_providers(&[provider]).is_err());
        }
    }

    #[test]
    fn a_provider_name_cannot_shadow_a_baseline_tool() {
        let provider = provider_of_one("fixtures", "nession_server_list_agents");
        let error = match McpCatalog::with_providers(&[provider]) {
            Ok(_) => panic!("a baseline name must not be shadowed"),
            Err(error) => error,
        };
        match error {
            CatalogError::NameConflict { name, owners } => {
                assert_eq!(name, "nession_server_list_agents");
                assert!(owners.contains("baseline catalog"), "{owners}");
                assert!(owners.contains("provider `fixtures`"), "{owners}");
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn two_providers_cannot_claim_one_name_with_different_contracts() {
        let first = provider_of_one("first", "fixture_echo");
        let second = FixtureProvider::new(
            "second",
            vec![Arc::new(DifferentContractTool("fixture_echo")) as Arc<dyn ToolHandler>],
        );
        let error = match McpCatalog::with_providers(&[first, second]) {
            Ok(_) => panic!("a second owner with a conflicting contract must be refused"),
            Err(error) => error,
        };
        match error {
            CatalogError::NameConflict { name, owners } => {
                assert_eq!(name, "fixture_echo");
                assert!(owners.contains("provider `first`"), "{owners}");
                assert!(owners.contains("provider `second`"), "{owners}");
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn a_provider_without_a_typed_output_is_rejected() {
        let provider = FixtureProvider::new(
            "untyped",
            vec![Arc::new(UntypedTool("fixture_untyped")) as Arc<dyn ToolHandler>],
        );
        let error = match McpCatalog::with_providers(&[provider]) {
            Ok(_) => panic!("an untyped contribution must be refused"),
            Err(error) => error,
        };
        assert!(matches!(
            error,
            CatalogError::Registry(RegistryError::MissingOutputSchema(name))
                if name == "fixture_untyped"
        ));
    }

    #[test]
    fn a_failing_provider_is_reported_and_preserves_the_live_generation() {
        let catalog = McpCatalog::with_providers(&[provider_of_one("fixtures", "fixture_echo")])
            .expect("catalog");
        let before = catalog.snapshot();

        let error = match catalog.reconfigure(&[Arc::new(FailingProvider)]) {
            Ok(_) => panic!("a failing provider must not swap the catalog"),
            Err(error) => error,
        };
        assert!(matches!(error, CatalogError::Provider { provider, .. } if provider == "failing"));

        let after = catalog.snapshot();
        assert!(
            Arc::ptr_eq(&before, &after),
            "the generation must be reused"
        );
        assert_eq!(after.revision(), FIRST_REVISION);
        assert_eq!(names(&after), {
            let mut expected = crate::tools::TOOL_NAMES.to_vec();
            expected.push("fixture_echo");
            expected
        });
    }

    #[test]
    fn a_rejected_conflict_leaves_the_live_catalog_and_revision_untouched() {
        let catalog = McpCatalog::with_providers(&[provider_of_one("fixtures", "fixture_echo")])
            .expect("catalog");
        let before = catalog.snapshot();

        let error = match catalog.reconfigure(&[
            provider_of_one("fixtures", "fixture_echo"),
            FixtureProvider::new(
                "intruder",
                vec![Arc::new(DifferentContractTool("fixture_echo")) as Arc<dyn ToolHandler>],
            ),
        ]) {
            Ok(_) => panic!("a conflicting regeneration must be refused"),
            Err(error) => error,
        };
        assert!(matches!(error, CatalogError::NameConflict { .. }));

        let after = catalog.snapshot();
        assert!(Arc::ptr_eq(&before, &after));
        assert_eq!(after.revision(), FIRST_REVISION);
    }

    #[test]
    fn an_explicit_reconfiguration_swaps_generations_atomically() {
        let catalog = McpCatalog::with_providers(&[provider_of_one("fixtures", "fixture_echo")])
            .expect("catalog");
        let first = catalog.snapshot();

        let second = catalog
            .reconfigure(&[
                provider_of_one("fixtures", "fixture_echo"),
                provider_of_one("extra", "fixture_extra"),
            ])
            .expect("reconfigured catalog");
        assert_eq!(second.revision(), FIRST_REVISION + 1);
        assert_eq!(catalog.revision(), FIRST_REVISION + 1);

        // The generation a request already took is immutable, so its view
        // cannot change under it when a later reconfiguration lands.
        assert!(!names(&first).contains(&"fixture_extra".to_string()));
        assert!(names(&second).contains(&"fixture_extra".to_string()));
        assert_eq!(first.revision(), FIRST_REVISION);
    }

    #[test]
    fn a_runtime_manifest_does_not_change_the_source_pinned_export_catalog() {
        // The Pages/Documents projection is built from the static baseline
        // registry, not from a live Agent catalog (`#3778` invariant 6). A
        // dynamic manifest can change what an endpoint advertises; it can
        // never replace the Rust-owned contract source.
        let export = || -> Vec<Value> {
            crate::tools::registry()
                .expect("baseline registry")
                .list()
                .iter()
                .map(|tool| serde_json::to_value(tool).expect("serialized Tool"))
                .collect()
        };
        let before = export();
        let provider = provider_of_one("fixtures", "fixture_echo");
        let manifest = McpCatalog::with_providers(&[provider as Arc<dyn McpToolProvider>])
            .expect("catalog")
            .manifest();
        assert_eq!(manifest.tools.len(), 1);
        let _ = McpCatalog::from_manifest(&manifest).expect("routed catalog");
        let after = export();
        assert_eq!(after, before);
        assert_eq!(after.len(), crate::tools::TOOL_NAMES.len());
    }

    #[test]
    fn providers_are_enumerated_only_by_explicit_composition() {
        let provider = provider_of_one("fixtures", "fixture_echo");
        let catalog = McpCatalog::with_providers(&[provider.clone() as Arc<dyn McpToolProvider>])
            .expect("catalog");
        assert_eq!(provider.enumerations(), 1);

        for _ in 0..10 {
            let snapshot = catalog.snapshot();
            let _ = snapshot.tools();
            let _ = snapshot.revision();
        }
        assert_eq!(
            provider.enumerations(),
            1,
            "reading the catalog must not re-enumerate a provider"
        );

        catalog
            .reconfigure(&[provider.clone() as Arc<dyn McpToolProvider>])
            .expect("explicit reconfiguration");
        assert_eq!(provider.enumerations(), 2);
    }

    // ── product Skills in one generation (`#4579`) ──────────────────────────

    use crate::skills::{McpSkillContribution, McpSkillFile};

    fn bundle(root: &str, owner: &str, reference: &'static str) -> McpSkillContribution {
        McpSkillContribution {
            owner_id: owner.to_string(),
            owner_version: "9.9.9".to_string(),
            root_name: root.to_string(),
            approved_files: vec![
                McpSkillFile::new(
                    "SKILL.md",
                    format!("---\nname: {root}\ndescription: Use {root}\n---\n\n# {root}\nsee references/guide.md\n")
                        .into_bytes(),
                ),
                McpSkillFile::new("references/guide.md", reference.as_bytes().to_vec()),
            ],
        }
    }

    struct SkillProvider {
        name: &'static str,
        tools: Vec<Arc<dyn ToolHandler>>,
        skill: Option<McpSkillContribution>,
    }

    impl SkillProvider {
        fn new(
            name: &'static str,
            tools: Vec<Arc<dyn ToolHandler>>,
            skill: Option<McpSkillContribution>,
        ) -> Arc<Self> {
            Arc::new(Self { name, tools, skill })
        }
    }

    impl McpToolProvider for SkillProvider {
        fn provider_name(&self) -> &str {
            self.name
        }

        fn tools(&self) -> Result<Vec<Arc<dyn ToolHandler>>, ToolProviderError> {
            Ok(self.tools.clone())
        }

        fn skill(&self) -> Result<Option<McpSkillContribution>, crate::skills::SkillPackageError> {
            Ok(self.skill.clone())
        }
    }

    fn skill_roots(snapshot: &CatalogSnapshot) -> Vec<String> {
        snapshot
            .skills()
            .packages()
            .iter()
            .map(|package| package.root_name().to_string())
            .collect()
    }

    #[test]
    fn the_baseline_generation_publishes_the_core_skill_only() {
        let catalog = McpCatalog::baseline().expect("baseline catalog");
        let snapshot = catalog.snapshot();
        assert_eq!(
            skill_roots(&snapshot),
            vec!["nession".to_string()],
            "the core bundle is baseline, so every host publishes exactly it"
        );
        let core = snapshot.skills().package("nession").expect("core bundle");
        assert_eq!(core.owner_id(), crate::skill_assets::CORE_SKILL_OWNER);
        assert_eq!(core.entry_uri(), "skill://nession/SKILL.md");
        assert_eq!(
            core.file_count(),
            crate::skill_assets::CORE_SKILL_FILES.len()
        );
        // The published bytes are the packaged bytes, not a hand-written summary.
        for entry in core.entries() {
            assert!(crate::skills::is_valid_digest(&entry.digest));
            assert!(snapshot
                .skills()
                .package_for_uri(&entry.uri)
                .is_some_and(|package| package.root_name() == "nession"));
        }
    }

    #[test]
    fn a_mismatched_skill_owner_rejects_the_candidate_generation() {
        let live = McpCatalog::with_providers(&[provider_of_one("fixtures", "fixture_echo")])
            .expect("catalog");
        let before = live.snapshot();
        let error = match live.reconfigure(&[SkillProvider::new(
            "claude-code",
            Vec::new(),
            Some(bundle("nession-claude", "another-owner", "# x\n")),
        )]) {
            Ok(_) => panic!("a Skill must be bound to the provider that declares it"),
            Err(error) => error,
        };
        assert!(matches!(error, CatalogError::SkillOwnerMismatch { .. }));
        assert!(
            Arc::ptr_eq(&before, &live.snapshot()),
            "the refused candidate left the live generation untouched"
        );
        assert_eq!(skill_roots(&before), vec!["nession".to_string()]);
    }

    #[test]
    fn an_invalid_bundle_rejects_the_candidate_and_keeps_the_live_generation() {
        let live = McpCatalog::baseline().expect("baseline catalog");
        let before = live.snapshot();
        let mut malformed = bundle("nession-claude", "claude-code", "# guide\n");
        malformed.approved_files[0].bytes = b"# no frontmatter at all\n".to_vec().into();
        let error = match live.reconfigure(&[SkillProvider::new(
            "claude-code",
            Vec::new(),
            Some(malformed),
        )]) {
            Ok(_) => panic!("a malformed bundle is an invalid candidate"),
            Err(error) => error,
        };
        assert!(matches!(error, CatalogError::SkillProvider { .. }));
        assert!(Arc::ptr_eq(&before, &live.snapshot()));
        assert_eq!(live.revision(), before.revision());
    }

    #[test]
    fn identical_bundles_from_two_providers_publish_one_skill() {
        let first = SkillProvider::new(
            "claude-code",
            vec![echo("fixture_echo")],
            Some(bundle("nession-claude", "claude-code", "# guide\n")),
        );
        // Two providers may carry one capability bundle — the shape a Server sees
        // when several Agents advertise the same owner at the same version. They
        // cannot both own one Tool name, so only the first contributes Tools; the
        // point under test is that the Skill still publishes exactly once.
        let second = SkillProvider::new(
            "claude-code",
            Vec::new(),
            Some(bundle("nession-claude", "claude-code", "# guide\n")),
        );
        let catalog = McpCatalog::with_providers(&[first, second]).expect("catalog");
        let snapshot = catalog.snapshot();
        // Order is by entry URI, so `nession-claude/` sorts before `nession/`.
        assert_eq!(skill_roots(&snapshot), ["nession-claude", "nession"]);
        assert_eq!(
            snapshot.skills().len(),
            2,
            "one Skill per owner, not per node"
        );
    }

    #[test]
    fn a_conflicting_root_is_withheld_and_the_core_and_tools_survive() {
        let conflicting = SkillProvider::new(
            "claude-code",
            vec![echo("fixture_echo")],
            Some(bundle("nession-claude", "claude-code", "# other bytes\n")),
        );
        let claimed = SkillProvider::new(
            "claude-code",
            vec![echo("fixture_echo_other")],
            Some(bundle("nession-claude", "claude-code", "# one bytes\n")),
        );
        let catalog = McpCatalog::with_providers(&[conflicting, claimed]).expect("catalog");
        let snapshot = catalog.snapshot();
        assert_eq!(skill_roots(&snapshot), vec!["nession".to_string()]);
        let exclusions = snapshot.skills().exclusions();
        assert_eq!(exclusions.len(), 1);
        assert_eq!(exclusions[0].root_name, "nession-claude");
        let meta = snapshot
            .skills()
            .exclusion_meta()
            .expect("a withheld root is observable");
        assert_eq!(meta[0]["reason"], "conflicting-claims");
        // Existing Tool routing is unaffected by the withheld bundle.
        assert_eq!(names(&snapshot), {
            let mut expected = crate::tools::registry()
                .expect("registry")
                .list()
                .iter()
                .map(|tool| tool.name.to_string())
                .collect::<Vec<_>>();
            expected.push("fixture_echo".to_string());
            expected.push("fixture_echo_other".to_string());
            expected
        });
    }

    #[test]
    fn a_multi_tool_provider_without_a_skill_publishes_only_its_tools() {
        let provider = SkillProvider::new(
            "many-tools",
            vec![
                echo("fixture_one"),
                echo("fixture_two"),
                echo("fixture_three"),
            ],
            None,
        );
        let catalog = McpCatalog::with_providers(&[provider]).expect("catalog");
        let snapshot = catalog.snapshot();
        assert_eq!(
            skill_roots(&snapshot),
            vec!["nession".to_string()],
            "the number of Tools says nothing about the number of Skills"
        );
        for tool in ["fixture_one", "fixture_two", "fixture_three"] {
            assert!(names(&snapshot).iter().any(|name| name == tool), "{tool}");
        }
    }

    #[tokio::test]
    async fn a_routed_resource_search_accepts_an_absent_agent_and_reports_cluster_unavailable() {
        // The standalone host adopts the Server's manifest. A resource-search
        // descriptor must not fall back to the per-Agent RoutedTool's
        // "`agent_id` is required" argument error; without cluster discovery it
        // reports unavailable (#4767).
        let manifest = McpToolManifest::new(vec![McpToolDescriptor {
            name: "fixture_resource_read".to_string(),
            provider: "fixture".to_string(),
            description: "read one resource".to_string(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "agent_id": { "type": ["string", "null"] },
                    "conversation_id": { "type": "string" }
                }
            }),
            output_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "state": { "type": "string" },
                    "candidates": { "type": "array", "items": { "type": "object" } },
                    "coverage": { "type": "object" }
                }
            }),
            routing: McpToolRouting::ResourceSearch,
            deprecation: None,
        }]);
        let catalog = McpCatalog::from_manifest(&manifest).expect("routed catalog");
        let context = ToolContext::new(
            Arc::new(crate::backend::UnavailableClusterBackend::new("no server")),
            Arc::new(crate::backend::UnavailableNodeBackend::new("no agent")),
        );
        let error = catalog
            .snapshot()
            .call(
                &context,
                "fixture_resource_read",
                Some(
                    json!({ "conversation_id": "c1" })
                        .as_object()
                        .cloned()
                        .expect("object"),
                ),
            )
            .await
            .expect_err("no cluster discovery");
        assert_eq!(error.kind, ToolErrorKind::Unavailable);
        assert!(
            error.message.contains("cluster discovery"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_resource_routed_descriptor_must_declare_the_merge_envelope() {
        let manifest = McpToolManifest::new(vec![McpToolDescriptor {
            name: "fixture_resource_read".to_string(),
            provider: "fixture".to_string(),
            description: "read one resource".to_string(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "agent_id": { "type": ["string", "null"] },
                    "conversation_id": { "type": "string" }
                }
            }),
            output_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": { "state": { "type": "string" } }
            }),
            routing: McpToolRouting::ResourceSearch,
            deprecation: None,
        }]);
        match McpCatalog::from_manifest(&manifest) {
            Err(CatalogError::MissingRoutingEnvelope { field, .. }) => {
                assert_eq!(field, "candidates")
            }
            Err(other) => panic!("expected a routing-envelope refusal, got {other:?}"),
            Ok(_) => panic!("expected a routing-envelope refusal, got a catalog"),
        }
    }

    #[test]
    fn a_host_routing_another_manifest_publishes_the_core_and_its_own_bundles() {
        // The standalone and Server-routed hosts never receive a bundle over the
        // wire; they compose it from their own build, keyed by the registered
        // owner identity, version and digest.
        let manifest = McpToolManifest::new(vec![McpToolDescriptor {
            name: "fixture_echo".to_string(),
            provider: "claude-code".to_string(),
            description: "echo".to_string(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["agent_id"],
                "properties": { "agent_id": { "type": "string" } }
            }),
            output_schema: json!({
                "type": "object",
                "properties": { "message": { "type": "string" } }
            }),
            routing: McpToolRouting::Agent,
            deprecation: None,
        }]);
        let bundle = bundle("nession-claude", "claude-code", "# guide\n");
        let provider: Arc<dyn McpToolProvider> =
            SkillProvider::new("claude-code", Vec::new(), Some(bundle.clone()));
        let catalog =
            McpCatalog::from_manifest_with_skills(&manifest, &[provider]).expect("catalog");
        let snapshot = catalog.snapshot();
        assert_eq!(
            snapshot
                .skills()
                .packages()
                .iter()
                .map(|package| package.root_name().to_string())
                .collect::<Vec<_>>(),
            ["nession-claude", "nession"],
            "the routed host publishes its own proven bundles beside the core one"
        );
        // The Tools stay the routed descriptors, not the bundle provider's.
        assert!(names(&snapshot).iter().any(|name| name == "fixture_echo"));
        assert_eq!(
            snapshot
                .skills()
                .package("nession-claude")
                .expect("published")
                .content_digest(),
            bundle.validate().expect("bundle").content_digest()
        );
    }

    #[test]
    fn a_host_routing_a_manifest_without_bundles_still_publishes_the_core_skill() {
        let manifest = McpToolManifest::new(Vec::new());
        let catalog = McpCatalog::from_manifest(&manifest).expect("catalog");
        assert_eq!(
            skill_roots(&catalog.snapshot()),
            vec!["nession".to_string()],
            "an old Agent manifest never removes the core bundle"
        );
    }

    #[test]
    fn the_manifest_announces_only_a_non_core_skill_from_the_packaged_bytes() {
        let provider = SkillProvider::new(
            "claude-code",
            vec![echo("fixture_echo")],
            Some(bundle("nession-claude", "claude-code", "# guide\n")),
        );
        let catalog = McpCatalog::with_providers(&[provider]).expect("catalog");
        let manifest = catalog.manifest();
        assert_eq!(manifest.tools.len(), 1);
        assert_eq!(
            manifest.skills.len(),
            1,
            "the core bundle is not advertised"
        );
        let announced = &manifest.skills[0];
        assert_eq!(announced.owner_id, "claude-code");
        assert_eq!(announced.root_name, "nession-claude");
        let snapshot = catalog.snapshot();
        let package = snapshot
            .skills()
            .package("nession-claude")
            .expect("published");
        assert_eq!(announced.content_digest, package.content_digest());
        assert_eq!(
            announced.file_count,
            u32::try_from(package.file_count()).expect("fits u32")
        );
        assert_eq!(announced.byte_size, package.byte_size());
    }
}
