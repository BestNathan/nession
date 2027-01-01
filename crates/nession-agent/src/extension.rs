//! Runtime extension composition (#678).
//!
//! The registry is a **composition boundary**, not a lookup table that happens
//! to be filled in at startup. Everything it routes is derived from what the
//! providers declared, and anything the declarations disagree about fails the
//! build here — at startup, naming both sides — rather than resolving by
//! whatever order the extensions happened to be listed in.
//!
//! ## What used to happen
//!
//! `handlers.insert(msg_type, …)` discarded its return value, so two
//! extensions claiming one message type silently produced a registry where the
//! **last one registered** won. No log, no error, no test — and the failure was
//! partial, because the loser's *other* message types still registered, so
//! nothing ever looked broken enough to investigate.
//!
//! ## Why the routes are derived rather than checked
//!
//! The design lists "provider advertises no handler" and "handler exists but not
//! advertised" as startup failures. Both are failures only while the advertised
//! set and the routed set are two lists. Deriving the routes from the
//! descriptors makes them one list, so neither state is constructible — which is
//! a stronger guarantee than detecting either after the fact.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use nession_common::extension::{
    AgentExtension, ExtensionEnvSensitivity, ExtensionEnvValueType, ExtensionUnitPolicy,
    SessionEnvPrepareOutcome, SessionEnvPrepareRequest,
};
use nession_common::session_activity::SessionActivityProvider;
use nession_protocol::{
    ContractVersion, DescriptorError, IdentityError, ProtocolDescriptor, ProtocolId,
    ProtocolManifest,
};
use serde_json::Value;
use tracing::debug;

/// Where one wire message type goes.
#[derive(Debug, Clone)]
struct Route {
    extension: usize,
    /// The Protocol Unit this wire locates, so a dispatch can say what it
    /// answered rather than only that it answered.
    id: ProtocolId,
    /// Every Contract Version of that Unit this wire carries.
    ///
    /// A list because the wire locates the Unit and the version selects the
    /// generation (`#963`): one Unit legitimately answers several versions over
    /// its one wire. A single version could neither describe what the runtime
    /// serves nor refuse a version it does not, and those are the same fact
    /// seen from the two sides of a call.
    ///
    /// Kept sorted and deduped so a refusal that names the offered set names it
    /// the same way twice.
    versions: Vec<ContractVersion>,
}

/// One compiled native tool default environment contribution with owner
/// provenance (#5238).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledNativeEnvDefault {
    pub key: String,
    pub value: String,
    pub description: String,
    pub required_prestart: bool,
    /// Stable extension name(s) that declared this identical default.
    pub owners: Vec<&'static str>,
}

/// One compiled user-configurable plugin ENV variable with owner provenance
/// (#5238).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledUserEnvConfig {
    pub key: String,
    pub owner: &'static str,
    pub namespace: String,
    pub value_type: ExtensionEnvValueType,
    pub sensitivity: ExtensionEnvSensitivity,
    pub description: String,
}

/// Immutable compiled Session ENV contribution catalog owned by
/// [`ExtensionRegistry`] (#5238).
///
/// Built once at Agent composition with zero async I/O or process-global
/// environment mutation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompiledExtensionEnvCatalog {
    pub native_defaults: Vec<CompiledNativeEnvDefault>,
    pub user_configs: Vec<CompiledUserEnvConfig>,
    pub namespaces: BTreeMap<String, &'static str>,
}

impl CompiledExtensionEnvCatalog {
    /// Ordered `(KEY, VALUE)` defaults contributed to newly created Sessions.
    pub fn native_default_pairs(&self) -> Vec<(String, String)> {
        self.native_defaults
            .iter()
            .map(|entry| (entry.key.clone(), entry.value.clone()))
            .collect()
    }

    /// Keys among `native_defaults` that require pre-start & future-pane
    /// delivery (no legacy post-start `export` fallback).
    pub fn required_prestart_keys(&self) -> Vec<String> {
        self.native_defaults
            .iter()
            .filter(|entry| entry.required_prestart)
            .map(|entry| entry.key.clone())
            .collect()
    }
}

/// Dispatches server-relayed commands to registered extensions, and describes
/// what this runtime offers.
///
/// Built once at startup; shared immutably across all connections.
pub struct ExtensionRegistry {
    routes: HashMap<String, Route>,
    /// Scheduling declarations, by wire. Absent means the runtime's read-only
    /// default; this lives outside the manifest because it is not contract
    /// data (#974).
    policies: HashMap<String, ExtensionUnitPolicy>,
    manifest: ProtocolManifest,
    env_catalog: CompiledExtensionEnvCatalog,
    extensions: Vec<Box<dyn AgentExtension>>,
}

/// What this registry composed, for diagnostics.
///
/// Hand-written rather than derived: the extensions are trait objects with no
/// `Debug`, and their names are already in the manifest's provenance. Printing
/// the manifest is the useful half — it is the thing an agent would log at
/// startup to answer "what am I actually offering?".
impl std::fmt::Debug for ExtensionRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExtensionRegistry")
            .field("routes", &self.routes.len())
            .field("manifest", &self.manifest)
            .finish()
    }
}

/// Why a set of extensions cannot be composed.
///
/// Every variant names **both** sides of a conflict. "Duplicate wire type" is
/// not actionable; "`repo.info` claimed by both `git` and `claude_code`" is,
/// and it is the difference between a five-minute fix and a bisect.
#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("`{owner}` cannot name its own contracts: {source}")]
    InvalidDeclaration {
        owner: &'static str,
        #[source]
        source: IdentityError,
    },

    #[error("`{owner}` declares a descriptor that is not self-consistent: {source}")]
    InconsistentDescriptor {
        owner: &'static str,
        #[source]
        source: DescriptorError,
    },

    #[error(
        "`{owner}` declares no contracts — an extension that serves nothing is a composition mistake"
    )]
    DeclaresNothing { owner: &'static str },

    #[error("wire message type `{wire}` is claimed by both `{first}` and `{second}`")]
    DuplicateWireType {
        wire: String,
        first: &'static str,
        second: &'static str,
    },

    #[error("protocol `{id}` is claimed by both `{first}` and `{second}`")]
    DuplicateProtocol {
        id: String,
        first: &'static str,
        second: &'static str,
    },

    #[error("`{wire}` is claimed by both `{first}` and `{second}`")]
    DuplicateCoreWireType {
        wire: String,
        first: String,
        second: String,
    },

    #[error("`{owner}` declares an execution policy for `{wire}`, which it does not serve")]
    PolicyForUnknownWire { owner: &'static str, wire: String },

    #[error("`{owner}` declares multiple execution policies for `{wire}`")]
    DuplicatePolicy { owner: &'static str, wire: String },

    #[error("`{owner}` declares an invalid or reserved ENV config namespace `{namespace}`")]
    InvalidEnvNamespace {
        owner: &'static str,
        namespace: String,
    },

    #[error("ENV config namespace `{namespace}` is claimed by both `{first}` and `{second}`")]
    DuplicateEnvNamespace {
        namespace: String,
        first: &'static str,
        second: &'static str,
    },

    #[error("`{owner}` declares an invalid ENV key `{key}`")]
    InvalidEnvKey { owner: &'static str, key: String },

    #[error("`{owner}` cannot claim protected runtime control ENV key `{key}`: {reason}")]
    ProtectedRuntimeEnvKey {
        owner: &'static str,
        key: String,
        reason: &'static str,
    },

    #[error("`{owner}` cannot declare Nession-prefixed key `{key}` as a native tool default")]
    MislabelledNativeEnvDefault { owner: &'static str, key: String },

    #[error(
        "`{owner}` declares user config key `{key}` outside its namespace `NESSION_{namespace}_*`"
    )]
    ConfigKeyOutsideNamespace {
        owner: &'static str,
        key: String,
        namespace: String,
    },

    #[error("user ENV config key `{key}` is claimed by both `{first}` and `{second}`")]
    DuplicateEnvConfig {
        key: String,
        first: &'static str,
        second: &'static str,
    },

    #[error("native ENV default `{key}` has conflicting values from `{first}` and `{second}`")]
    ConflictingNativeEnvDefault {
        key: String,
        first: &'static str,
        second: &'static str,
    },
}

impl ExtensionRegistry {
    /// Compose a set of extensions, or say why they cannot be composed.
    ///
    /// `provider` names the runtime for the manifest — an agent id, or whatever
    /// identifies this process to a consumer resolving against it.
    ///
    /// `core` is the other half of what this runtime serves: the Protocol Units
    /// whose handlers are the agent's own methods rather than an
    /// [`AgentExtension`] (`#678`, Phase 6). They are **named here and routed
    /// elsewhere** — [`crate::connection::server_client`] dispatches them from
    /// the same declaration that produces this list — so the registry's job is
    /// only to put them in the manifest and to refuse a collision with an
    /// extension. A wire type claimed by both halves would route to one of them
    /// and silently never reach the other, which is the failure the derivations
    /// on each side exist to prevent between themselves.
    pub fn new(
        provider: impl Into<String>,
        extensions: Vec<Box<dyn AgentExtension>>,
        core: Vec<ProtocolDescriptor>,
    ) -> Result<Self, RegistryError> {
        let mut routes: HashMap<String, Route> = HashMap::new();
        let mut policies: HashMap<String, ExtensionUnitPolicy> = HashMap::new();
        let mut declared: Vec<ProtocolDescriptor> = Vec::new();
        // Which extension owns each Protocol Unit, for the duplicate check.
        let mut owner_of: BTreeMap<String, &'static str> = BTreeMap::new();

        for (extension, unit) in extensions.iter().enumerate() {
            let owner = unit.name();

            let descriptors = unit
                .descriptors()
                .map_err(|source| RegistryError::InvalidDeclaration { owner, source })?;

            if descriptors.is_empty() {
                return Err(RegistryError::DeclaresNothing { owner });
            }

            // The wires this extension actually serves, so a scheduling
            // declaration cannot name somebody else's unit.
            let mut provider_wires: BTreeSet<String> = BTreeSet::new();

            for descriptor in descriptors {
                descriptor
                    .validate()
                    .map_err(|source| RegistryError::InconsistentDescriptor { owner, source })?;

                let id = descriptor.id.as_str().to_string();
                if let Some(first) = owner_of.get(&id) {
                    return Err(RegistryError::DuplicateProtocol {
                        id,
                        first,
                        second: owner,
                    });
                }
                owner_of.insert(id, owner);

                for contract in &descriptor.contracts {
                    for wire in &contract.wire {
                        provider_wires.insert(wire.clone());
                        match routes.entry(wire.clone()) {
                            Entry::Occupied(mut occupied) => {
                                let route = occupied.get_mut();
                                // The same Unit at another version is the shape
                                // `#963` exists for — the wire locates the Unit,
                                // the version selects the generation — so a
                                // second claim from the *same* Unit adds a
                                // version rather than colliding.
                                //
                                // Anything else is still a collision. A
                                // different Unit on this wire would make
                                // `unit_for_wire` ambiguous; a different
                                // extension cannot even get here, because
                                // `owner_of` above already refused one Unit
                                // claimed twice.
                                if route.extension != extension || route.id != descriptor.id {
                                    let first = extensions
                                        .get(route.extension)
                                        .map_or("unknown", |e| e.name());
                                    return Err(RegistryError::DuplicateWireType {
                                        wire: wire.clone(),
                                        first,
                                        second: owner,
                                    });
                                }
                                route.versions.push(contract.version);
                                route.versions.sort();
                                route.versions.dedup();
                            }
                            Entry::Vacant(vacant) => {
                                vacant.insert(Route {
                                    extension,
                                    id: descriptor.id.clone(),
                                    versions: vec![contract.version],
                                });
                            }
                        }
                    }
                }

                declared.push(descriptor);
            }

            // Scheduling declarations are validated against the provider's own
            // routes, then kept out of the manifest: they are implementation,
            // not contract (#974).
            for (wire, policy) in unit.execution_policies() {
                if !provider_wires.contains(wire) {
                    return Err(RegistryError::PolicyForUnknownWire {
                        owner,
                        wire: wire.to_string(),
                    });
                }
                if policies.insert(wire.to_string(), policy).is_some() {
                    return Err(RegistryError::DuplicatePolicy {
                        owner,
                        wire: wire.to_string(),
                    });
                }
            }
        }

        // The core half, after the extension half so a collision can name which
        // side claimed the wire type first.
        //
        // `core` is the union of this agent's own dispatchers — one list per
        // transport, both answering for this one provider — so the same unit
        // legitimately arrives twice with the wire types each path uses. A wire
        // claimed by two *units* is still a failure: the generated `match` would
        // take the first arm and leave the second unreachable, which is the
        // state the two derivations exist to make unconstructible. A wire
        // claimed twice by the *same* unit is that unit being served on two
        // transports, and both arms dispatch it.
        let mut core_wires: BTreeMap<String, String> = BTreeMap::new();

        for descriptor in core {
            descriptor
                .validate()
                .map_err(|source| RegistryError::InconsistentDescriptor {
                    owner: crate::protocol::OWNER,
                    source,
                })?;

            let unit = descriptor.id.as_str().to_string();

            for contract in &descriptor.contracts {
                for wire in &contract.wire {
                    if let Some(existing) = routes.get(wire) {
                        let first = extensions
                            .get(existing.extension)
                            .map_or("unknown", |e| e.name())
                            .to_string();
                        return Err(RegistryError::DuplicateCoreWireType {
                            wire: wire.clone(),
                            first,
                            second: unit,
                        });
                    }

                    // Core against core. A repeat of the *same* unit is not a
                    // collision: `session.capture_preview` is answered for the
                    // central server and for a browser connecting directly, and
                    // that is one contract on two transports — the framing
                    // around it is the transport's, and the two payloads differ
                    // only by the server's `request_id` correlation.
                    if let Some(first) = core_wires.insert(wire.clone(), unit.clone()) {
                        if first != unit {
                            return Err(RegistryError::DuplicateCoreWireType {
                                wire: wire.clone(),
                                first,
                                second: unit,
                            });
                        }
                    }
                }
            }

            declared.push(descriptor);
        }

        let env_catalog = compile_extension_env_catalog(&extensions)?;

        Ok(Self {
            routes,
            policies,
            // Derived from what was actually composed. A contract that exists in
            // a crate but is declared by no extension is absent here, which is
            // the whole point of deriving rather than listing.
            manifest: ProtocolManifest::from_descriptors(provider, &declared),
            env_catalog,
            extensions,
        })
    }

    /// Compiled declarative Session ENV contributions owned by this registry
    /// (#5238). Pure in-memory read; performs no async I/O or mutation.
    pub fn session_env_catalog(&self) -> &CompiledExtensionEnvCatalog {
        &self.env_catalog
    }

    /// Run each registered extension's optional pre-start Session preparation
    /// hook (#5238), validating that derived keys never claim protected runtime
    /// controls or silently override unrelated user-owned overlay keys.
    pub fn prepare_session_env(
        &self,
        request: &SessionEnvPrepareRequest,
    ) -> anyhow::Result<SessionEnvPrepareOutcome> {
        let user_overlay: BTreeSet<&str> = request
            .user_overlay_keys
            .iter()
            .map(String::as_str)
            .collect();
        let mut combined_env: BTreeMap<String, (String, &'static str)> = BTreeMap::new();
        let mut combined_required: BTreeSet<String> = BTreeSet::new();

        for ext in &self.extensions {
            let owner = ext.name();
            let outcome = ext.prepare_session_env(request)?;
            for (key, value) in outcome.derived_env {
                if !is_valid_portable_env_key(&key) {
                    anyhow::bail!("extension `{owner}` produced invalid derived ENV key `{key}`");
                }
                if let Some(reason) = protected_extension_env_key_reason(&key) {
                    anyhow::bail!(
                        "extension `{owner}` cannot derive protected runtime control `{key}`: {reason}"
                    );
                }
                if user_overlay.contains(key.as_str()) {
                    anyhow::bail!(
                        "extension `{owner}` cannot silently override user-configured ENV key `{key}`"
                    );
                }
                if let Some((existing_val, existing_owner)) = combined_env.get(&key) {
                    if existing_val != &value {
                        anyhow::bail!(
                            "derived ENV key `{key}` has conflicting values from `{existing_owner}` and `{owner}`"
                        );
                    }
                } else {
                    combined_env.insert(key, (value, owner));
                }
            }
            for req_key in outcome.required_keys {
                if !combined_env.contains_key(&req_key) {
                    anyhow::bail!(
                        "extension `{owner}` marked undeclared derived key `{req_key}` as required"
                    );
                }
                combined_required.insert(req_key);
            }
        }

        Ok(SessionEnvPrepareOutcome {
            derived_env: combined_env.into_iter().map(|(k, (v, _))| (k, v)).collect(),
            required_keys: combined_required.into_iter().collect(),
        })
    }

    /// What this runtime offers — the manifest a peer resolves against.
    pub fn manifest(&self) -> &ProtocolManifest {
        &self.manifest
    }

    /// The scheduling declaration for an extension wire, or `None` for the
    /// runtime's read-only default.
    ///
    /// Absence is the existing behaviour every read-only provider relies on,
    /// which is why it is an `Option` rather than a defaulted enum value.
    pub fn unit_policy(&self, wire: &str) -> Option<ExtensionUnitPolicy> {
        self.policies.get(wire).copied()
    }

    /// The Session Activity providers this composition contributes (#3800).
    ///
    /// Sourced from the composed extensions rather than a caller-supplied
    /// list: contributing activity is a property of the extension that owns
    /// the workload, so it cannot be added beside the registry without also
    /// being served by it.
    pub fn activity_providers(&self) -> Vec<Arc<dyn SessionActivityProvider>> {
        self.extensions
            .iter()
            .filter_map(|extension| extension.session_activity_provider())
            .collect()
    }

    /// Try to dispatch a message. Returns `Some(response)` if handled, `None` to
    /// fall through to built-in handlers.
    pub async fn dispatch(&self, msg_type: &str, payload: Value) -> Option<anyhow::Result<Value>> {
        let route = self.routes.get(msg_type)?;
        let ext = self.extensions.get(route.extension)?;

        if let Err(refusal) = self.check_named_version(route, &payload) {
            debug!("Extension dispatch refused: {}", refusal);
            return Some(Err(refusal));
        }

        debug!(
            "Extension dispatch: {} → {} (protocol: {})",
            ext.name(),
            msg_type,
            route.id
        );
        // `msg_type` and not a stripped copy of it: the wire *is* the protocol
        // id now, so the extension is handed exactly the name it declared.
        //
        // The resolved version travels in the payload rather than as an
        // argument, because that is where the contract puts it. Which shape the
        // provider API should take for a Unit that serves several generations
        // is `#963` Open Question 2, and answering it here would answer it for
        // every provider before the question has been asked.
        Some(ext.handle_command(msg_type, payload).await)
    }

    /// Refuse a message whose named `contract_version` this Unit does not serve.
    ///
    /// The wire locates the Unit and the version selects the generation, so a
    /// named version nobody serves must not reach the handler: the handler
    /// would read the payload as whichever generation it knows, which is the
    /// silent misread the version field exists to prevent.
    ///
    /// A message naming *no* version still passes, deliberately. That is the
    /// current behaviour rather than the target one — `#963` Stage 3 owns
    /// changing it, and owning it separately keeps this check from quietly
    /// becoming the place that decided it.
    ///
    /// The Server makes the same check at its relay boundary, in the same
    /// words. This is the boundary a browser talking to the agent directly
    /// (P2P) reaches, and two boundaries disagreeing about what "unsupported"
    /// means is how a version negotiation gets bypassed.
    fn check_named_version(&self, route: &Route, payload: &Value) -> Result<(), anyhow::Error> {
        let Some(named) = payload.get("contract_version") else {
            return Ok(());
        };

        // A version that is not a number is not a version. Reading it as
        // "absent" would relay a message whose version nobody checked, which is
        // the one thing the field exists to make impossible.
        let number = named
            .as_u64()
            .ok_or_else(|| anyhow::anyhow!("`contract_version` must be a number, got {named}"))?;

        let offered = &route.versions;
        if offered.iter().any(|v| u64::from(v.get()) == number) {
            return Ok(());
        }

        Err(anyhow::anyhow!(
            "`{}` offers `{}` at {offered:?}, not v{number}",
            self.manifest.provider,
            route.id
        ))
    }
}

fn is_valid_portable_env_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_valid_env_namespace(ns: &str) -> bool {
    if ns.is_empty() || ns.len() > 32 {
        return false;
    }
    let reserved = matches!(
        ns,
        "RUNTIME" | "SESSION" | "PARENT" | "PARENT_SESSION" | "MCP" | "HOME" | "TMUX"
    );
    if reserved {
        return false;
    }
    let mut chars = ns.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_uppercase()
        && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// Shared protected runtime-control key check for extension ENV declarations
/// and derived variables (#5238). Delegates to the canonical reserved-key
/// owner in `crate::tmux::env::reserved_key_reason` plus `NESSION_MCP_TOKEN`.
fn protected_extension_env_key_reason(key: &str) -> Option<&'static str> {
    if let Some(reason) = crate::tmux::env::reserved_key_reason(key) {
        return Some(reason);
    }
    if key == "NESSION_MCP_TOKEN" {
        return Some("MCP session token is owned by explicit Session credentials, not extensions");
    }
    None
}

fn compile_extension_env_catalog(
    extensions: &[Box<dyn AgentExtension>],
) -> Result<CompiledExtensionEnvCatalog, RegistryError> {
    let mut namespaces: BTreeMap<String, &'static str> = BTreeMap::new();
    let mut native_defaults: BTreeMap<String, CompiledNativeEnvDefault> = BTreeMap::new();
    let mut user_configs: BTreeMap<String, CompiledUserEnvConfig> = BTreeMap::new();

    for ext in extensions {
        let owner = ext.name();
        let contribution = ext.session_env_contribution();

        if let Some(ns) = &contribution.config_namespace {
            if !is_valid_env_namespace(ns) {
                return Err(RegistryError::InvalidEnvNamespace {
                    owner,
                    namespace: ns.clone(),
                });
            }
            if let Some(&first) = namespaces.get(ns) {
                if first != owner {
                    return Err(RegistryError::DuplicateEnvNamespace {
                        namespace: ns.clone(),
                        first,
                        second: owner,
                    });
                }
            } else {
                namespaces.insert(ns.clone(), owner);
            }
        } else if !contribution.user_configs.is_empty() {
            return Err(RegistryError::InvalidEnvNamespace {
                owner,
                namespace: String::new(),
            });
        }

        for cfg in contribution.user_configs {
            if !is_valid_portable_env_key(&cfg.key) {
                return Err(RegistryError::InvalidEnvKey {
                    owner,
                    key: cfg.key,
                });
            }
            if let Some(reason) = protected_extension_env_key_reason(&cfg.key) {
                return Err(RegistryError::ProtectedRuntimeEnvKey {
                    owner,
                    key: cfg.key,
                    reason,
                });
            }
            let ns = contribution.config_namespace.as_deref().unwrap_or_default();
            let expected_prefix = format!("NESSION_{ns}_");
            if !cfg.key.starts_with(&expected_prefix) || cfg.key.len() <= expected_prefix.len() {
                return Err(RegistryError::ConfigKeyOutsideNamespace {
                    owner,
                    key: cfg.key,
                    namespace: ns.to_string(),
                });
            }
            if let Some(existing) = user_configs.get(&cfg.key) {
                return Err(RegistryError::DuplicateEnvConfig {
                    key: cfg.key,
                    first: existing.owner,
                    second: owner,
                });
            }
            user_configs.insert(
                cfg.key.clone(),
                CompiledUserEnvConfig {
                    key: cfg.key,
                    owner,
                    namespace: ns.to_string(),
                    value_type: cfg.value_type,
                    sensitivity: cfg.sensitivity,
                    description: cfg.description,
                },
            );
        }

        for def in contribution.native_defaults {
            if !is_valid_portable_env_key(&def.key) {
                return Err(RegistryError::InvalidEnvKey {
                    owner,
                    key: def.key,
                });
            }
            if let Some(reason) = protected_extension_env_key_reason(&def.key) {
                return Err(RegistryError::ProtectedRuntimeEnvKey {
                    owner,
                    key: def.key,
                    reason,
                });
            }
            if def.key.starts_with("NESSION_") {
                return Err(RegistryError::MislabelledNativeEnvDefault {
                    owner,
                    key: def.key,
                });
            }
            if let Some(existing) = native_defaults.get_mut(&def.key) {
                if existing.value != def.value {
                    let first = existing.owners.first().copied().unwrap_or("unknown");
                    return Err(RegistryError::ConflictingNativeEnvDefault {
                        key: def.key,
                        first,
                        second: owner,
                    });
                }
                existing.required_prestart |= def.required_prestart;
                if !existing.owners.contains(&owner) {
                    existing.owners.push(owner);
                }
            } else {
                native_defaults.insert(
                    def.key.clone(),
                    CompiledNativeEnvDefault {
                        key: def.key,
                        value: def.value,
                        description: def.description,
                        required_prestart: def.required_prestart,
                        owners: vec![owner],
                    },
                );
            }
        }
    }

    Ok(CompiledExtensionEnvCatalog {
        native_defaults: native_defaults.into_values().collect(),
        user_configs: user_configs.into_values().collect(),
        namespaces,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use nession_protocol::{ContractDescriptor, ProtocolDescriptor};

    /// One extension's declaration, describable without a real provider.
    struct Fake {
        name: &'static str,
        descriptor_id: &'static str,
        wire: &'static str,
    }

    impl Fake {
        fn new(name: &'static str, descriptor_id: &'static str, wire: &'static str) -> Self {
            Self {
                name,
                descriptor_id,
                wire,
            }
        }
    }

    #[async_trait]
    impl AgentExtension for Fake {
        fn name(&self) -> &'static str {
            self.name
        }

        fn descriptors(&self) -> Result<Vec<ProtocolDescriptor>, IdentityError> {
            Ok(vec![ProtocolDescriptor::new(
                self.descriptor_id,
                "test",
                vec![ContractDescriptor::new(ContractVersion::V1, &[self.wire])],
            )?])
        }

        async fn handle_command(&self, _command: &str, _payload: Value) -> anyhow::Result<Value> {
            Ok(Value::Null)
        }
    }

    /// An extension that declares nothing at all.
    struct Silent;

    #[async_trait]
    impl AgentExtension for Silent {
        fn name(&self) -> &'static str {
            "silent"
        }

        fn descriptors(&self) -> Result<Vec<ProtocolDescriptor>, IdentityError> {
            Ok(Vec::new())
        }

        async fn handle_command(&self, _command: &str, _payload: Value) -> anyhow::Result<Value> {
            Ok(Value::Null)
        }
    }

    fn compose(
        extensions: Vec<Box<dyn AgentExtension>>,
    ) -> Result<ExtensionRegistry, RegistryError> {
        ExtensionRegistry::new("agent-a", extensions, Vec::new())
    }

    fn compose_with_core(
        extensions: Vec<Box<dyn AgentExtension>>,
        core: Vec<ProtocolDescriptor>,
    ) -> Result<ExtensionRegistry, RegistryError> {
        ExtensionRegistry::new("agent-a", extensions, core)
    }

    /// A core descriptor, built the way the agent builds them.
    fn core(id: &str, wire: &str) -> ProtocolDescriptor {
        ProtocolDescriptor::new(
            id,
            crate::protocol::OWNER,
            vec![ContractDescriptor::new(ContractVersion::V1, &[wire])],
        )
        .unwrap()
    }

    /// An extension that contributes one Session Activity provider (#3800).
    struct ActivityExtension;

    #[async_trait]
    impl AgentExtension for ActivityExtension {
        fn name(&self) -> &'static str {
            "activity"
        }

        fn descriptors(&self) -> Result<Vec<ProtocolDescriptor>, IdentityError> {
            Ok(vec![ProtocolDescriptor::new(
                "fake.activity",
                "test",
                vec![ContractDescriptor::new(
                    ContractVersion::V1,
                    &["fake.activity"],
                )],
            )?])
        }

        async fn handle_command(&self, _command: &str, _payload: Value) -> anyhow::Result<Value> {
            Ok(Value::Null)
        }

        fn session_activity_provider(
            &self,
        ) -> Option<Arc<dyn nession_common::session_activity::SessionActivityProvider>> {
            Some(Arc::new(FixedProvider))
        }
    }

    struct FixedProvider;

    #[async_trait]
    impl nession_common::session_activity::SessionActivityProvider for FixedProvider {
        fn id(&self) -> &'static str {
            "fake"
        }

        fn class(&self) -> nession_common::session_activity::WorkloadClass {
            nession_common::session_activity::WorkloadClass::GenericShell
        }

        async fn probe(
            &self,
            _context: &nession_common::session_activity::SessionActivityContext,
        ) -> anyhow::Result<Option<nession_common::session_activity::ActivityLevel>> {
            Ok(None)
        }
    }

    #[test]
    fn activity_providers_come_from_the_composed_extensions() {
        let registry = compose(vec![
            Box::new(Fake::new("git", "git.status", "git.status")),
            Box::new(ActivityExtension),
        ])
        .unwrap();

        let providers = registry.activity_providers();
        assert_eq!(
            providers.len(),
            1,
            "only the contributing extension appears"
        );
        assert_eq!(providers[0].id(), "fake");
    }

    #[test]
    fn a_well_formed_pair_composes_and_derives_a_manifest() {
        let registry = compose(vec![
            Box::new(Fake::new("git", "git.status", "git.status")),
            Box::new(Fake::new(
                "claude_code",
                "claude-code.read",
                "claude-code.read",
            )),
        ])
        .unwrap();

        let manifest = registry.manifest();
        assert_eq!(manifest.provider, "agent-a");
        assert!(manifest.offers(&ProtocolId::new("git.status").unwrap()));
        assert!(manifest.offers(&ProtocolId::new("claude-code.read").unwrap()));
        // Nothing composed, nothing advertised — the point of deriving rather
        // than listing.
        assert!(!manifest.offers(&ProtocolId::new("git.diff").unwrap()));
    }

    #[test]
    fn two_providers_claiming_one_wire_type_fail_and_both_are_named() {
        // The regression this whole change exists for: this used to be a silent
        // `handlers.insert`, where the second registration won and the first
        // provider's route vanished without a log line.
        let err = compose(vec![
            Box::new(Fake::new("git", "git.status", "shared.thing")),
            Box::new(Fake::new("claude_code", "claude-code.read", "shared.thing")),
        ])
        .unwrap_err();

        assert!(
            matches!(err, RegistryError::DuplicateWireType { .. }),
            "got {err:?}"
        );
        let text = err.to_string();
        assert!(text.contains("git"), "must name the first claimant: {text}");
        assert!(
            text.contains("claude_code"),
            "must name the second claimant: {text}"
        );
        assert!(
            text.contains("shared.thing"),
            "must name the wire type: {text}"
        );
    }

    fn v(n: u32) -> ContractVersion {
        ContractVersion::new(n).unwrap()
    }

    /// One extension declaring one Unit at several contract versions, all on
    /// that Unit's one wire.
    struct Versioned {
        name: &'static str,
        id: &'static str,
        wire: &'static str,
        versions: Vec<ContractVersion>,
    }

    #[async_trait]
    impl AgentExtension for Versioned {
        fn name(&self) -> &'static str {
            self.name
        }

        fn descriptors(&self) -> Result<Vec<ProtocolDescriptor>, IdentityError> {
            Ok(vec![ProtocolDescriptor::new(
                self.id,
                "test",
                self.versions
                    .iter()
                    .map(|version| ContractDescriptor::new(*version, &[self.wire]))
                    .collect(),
            )?])
        }

        async fn handle_command(&self, command: &str, payload: Value) -> anyhow::Result<Value> {
            // Echoes what it was handed, so a test can prove the resolved
            // version actually reached the handler rather than being dropped on
            // the way through.
            Ok(serde_json::json!({ "handled": command, "payload": payload }))
        }
    }

    #[test]
    fn one_unit_may_declare_two_versions_over_its_one_wire() {
        // The shape `#963` exists for: `git.status = [v1, v2]`. This was
        // impossible twice over — the descriptor refused two versions sharing a
        // wire, and the registry refused the second claim of it here.
        let registry = compose(vec![Box::new(Versioned {
            name: "git",
            id: "git.status",
            wire: "git.status",
            versions: vec![v(1), v(2)],
        })])
        .expect("one Unit at two versions over one wire composes");

        let support = registry
            .manifest()
            .support(&ProtocolId::new("git.status").unwrap())
            .expect("the unit is advertised");
        assert_eq!(support.versions, vec![v(1), v(2)]);
        assert_eq!(support.wire, vec!["git.status".to_string()]);
    }

    #[tokio::test]
    async fn dispatch_accepts_a_version_the_unit_serves() {
        let registry = compose(vec![Box::new(Versioned {
            name: "git",
            id: "git.status",
            wire: "git.status",
            versions: vec![v(1), v(2)],
        })])
        .unwrap();

        let value = registry
            .dispatch("git.status", serde_json::json!({ "contract_version": 2 }))
            .await
            .expect("the wire is routed")
            .expect("v2 is served");

        assert_eq!(value["handled"], "git.status");
        assert_eq!(
            value["payload"]["contract_version"], 2,
            "the resolved version has to reach the handler, or it cannot pick \
             a generation to answer in"
        );
    }

    #[tokio::test]
    async fn dispatch_refuses_a_version_the_unit_does_not_serve() {
        // The second half of "a declared version with no handler". Handing v2
        // to a v1-only handler would let it read the payload as the generation
        // it knows — the silent misread the version field exists to prevent.
        let registry = compose(vec![Box::new(Versioned {
            name: "git",
            id: "git.status",
            wire: "git.status",
            versions: vec![v(1)],
        })])
        .unwrap();

        let err = registry
            .dispatch("git.status", serde_json::json!({ "contract_version": 2 }))
            .await
            .expect("the wire is routed")
            .expect_err("v2 is not served");

        let text = err.to_string();
        assert!(text.contains("git.status"), "must name the unit: {text}");
        assert!(
            text.contains("v2"),
            "must name the version asked for: {text}"
        );
        assert!(text.contains("[v1]"), "must name what is offered: {text}");
    }

    #[tokio::test]
    async fn dispatch_refuses_a_named_version_that_is_not_a_number() {
        // `"2"` is a peer's spelling, not a Contract Version. Reading it as
        // absent would relay a message whose version nobody checked.
        let registry = compose(vec![Box::new(Versioned {
            name: "git",
            id: "git.status",
            wire: "git.status",
            versions: vec![v(1)],
        })])
        .unwrap();

        let err = registry
            .dispatch("git.status", serde_json::json!({ "contract_version": "2" }))
            .await
            .expect("the wire is routed")
            .expect_err("a non-numeric version is not a version");

        assert!(
            err.to_string().contains("contract_version"),
            "must say which field it could not read: {err}"
        );
    }

    #[tokio::test]
    async fn dispatch_still_answers_a_message_that_names_no_version() {
        // Pinned on purpose. This is the *current* behaviour, not the target
        // one: `#963` Stage 3 owns making an unversioned call a refusal, and
        // that is blocked on a decision about how wide the refusal should be.
        // The test exists so the change is visible when it lands instead of
        // arriving as a surprise — and so nobody reads this silence as a
        // version check that passed.
        let registry = compose(vec![Box::new(Versioned {
            name: "git",
            id: "git.status",
            wire: "git.status",
            versions: vec![v(1), v(2)],
        })])
        .unwrap();

        let value = registry
            .dispatch("git.status", serde_json::json!({ "session": "a:work" }))
            .await
            .expect("the wire is routed")
            .expect("an unversioned call is still answered today");

        assert_eq!(value["handled"], "git.status");
    }

    #[tokio::test]
    async fn a_consumer_and_a_provider_meet_at_the_highest_common_version() {
        // The two claims joined, and neither is checkable alone: that a Unit
        // composes v1+v2 and advertises `[1, 2]`, that a v1-only consumer lands
        // on v1 while a v2-capable one lands on v2, and that whatever each
        // resolved is a version this runtime then actually answers.
        //
        // Resolution agreeing with a manifest is not the same fact as
        // resolution agreeing with a runtime — that needs the dispatcher.
        let registry = compose(vec![Box::new(Versioned {
            name: "git",
            id: "git.status",
            wire: "git.status",
            versions: vec![v(1), v(2)],
        })])
        .unwrap();

        let unit = ProtocolId::new("git.status").unwrap();
        let manifest = registry.manifest();
        assert_eq!(
            manifest.support(&unit).map(|s| s.versions.clone()),
            Some(vec![v(1), v(2)]),
            "the manifest has to declare both, or the older one is unreachable"
        );

        let v1_only = nession_protocol::resolve(&unit, &[v(1)], manifest)
            .expect("a v1-only consumer shares v1");
        assert_eq!(v1_only, v(1));

        let v2_capable = nession_protocol::resolve(&unit, &[v(1), v(2)], manifest)
            .expect("a v2-capable consumer shares v2");
        assert_eq!(v2_capable, v(2));

        for resolved in [v1_only, v2_capable] {
            let payload =
                serde_json::json!({ "contract_version": resolved.get(), "session": "a:work" });
            let value = registry
                .dispatch("git.status", payload)
                .await
                .expect("the wire is routed")
                .unwrap_or_else(|e| {
                    panic!("{resolved} was resolved against this manifest but refused: {e}")
                });
            assert_eq!(value["payload"]["contract_version"], resolved.get());
        }
    }

    #[test]
    fn two_providers_claiming_one_protocol_fail() {
        let err = compose(vec![
            Box::new(Fake::new("git", "shared.thing", "git.thing")),
            Box::new(Fake::new(
                "claude_code",
                "shared.thing",
                "claude-code.thing",
            )),
        ])
        .unwrap_err();

        assert!(
            matches!(err, RegistryError::DuplicateProtocol { .. }),
            "got {err:?}"
        );
        assert!(err.to_string().contains("shared.thing"));
    }

    /// A provider that serves one read unit and declares scheduling for it.
    struct PolicyProvider {
        declared: Vec<(&'static str, ExtensionUnitPolicy)>,
    }

    impl PolicyProvider {
        fn new(declared: Vec<(&'static str, ExtensionUnitPolicy)>) -> Self {
            Self { declared }
        }
    }

    #[async_trait]
    impl AgentExtension for PolicyProvider {
        fn name(&self) -> &'static str {
            "demo"
        }

        fn descriptors(&self) -> Result<Vec<ProtocolDescriptor>, IdentityError> {
            Ok(vec![ProtocolDescriptor::new(
                "demo.run",
                "test",
                vec![ContractDescriptor::new(ContractVersion::V1, &["demo.run"])],
            )?])
        }

        fn execution_policies(&self) -> Vec<(&'static str, ExtensionUnitPolicy)> {
            self.declared.clone()
        }

        async fn handle_command(&self, _command: &str, _payload: Value) -> anyhow::Result<Value> {
            Ok(Value::Null)
        }
    }

    #[test]
    fn a_provider_declares_a_units_lane_beside_its_contracts() {
        // #974: scheduling is provider-owned and separate from the manifest.
        let registry = compose(vec![Box::new(PolicyProvider::new(vec![(
            "demo.run",
            ExtensionUnitPolicy::SessionMutation,
        )]))])
        .unwrap();

        assert_eq!(
            registry.unit_policy("demo.run"),
            Some(ExtensionUnitPolicy::SessionMutation)
        );
        assert_eq!(
            registry.unit_policy("demo.other"),
            None,
            "an undeclared unit keeps the read-only default"
        );

        // Policy is implementation, not contract: it must not appear in the
        // manifest a consumer resolves against.
        let manifest = serde_json::to_string(registry.manifest()).unwrap();
        assert!(
            !manifest.contains("SessionMutation") && !manifest.contains("session_mutation"),
            "scheduling must not leak into the consumer-visible contract: {manifest}"
        );
    }

    #[test]
    fn repeated_policies_fail_even_when_identical() {
        use ExtensionUnitPolicy::{Query, SessionMutation};
        for second in [Query, SessionMutation] {
            let err = compose(vec![Box::new(PolicyProvider::new(vec![
                ("demo.run", SessionMutation),
                ("demo.run", second),
            ]))])
            .unwrap_err();
            assert!(
                matches!(err, RegistryError::DuplicatePolicy { wire, .. } if wire == "demo.run")
            );
        }
    }

    #[test]
    fn a_policy_for_a_unit_the_provider_does_not_serve_fails_composition() {
        let err = compose(vec![Box::new(PolicyProvider::new(vec![(
            "demo.other",
            ExtensionUnitPolicy::SessionMutation,
        )]))])
        .unwrap_err();
        assert!(
            matches!(err, RegistryError::PolicyForUnknownWire { .. }),
            "got {err:?}"
        );
        let text = err.to_string();
        assert!(text.contains("demo.other"), "must name the wire: {text}");
    }

    #[test]
    fn an_extension_that_declares_nothing_is_a_composition_mistake() {
        // Not a harmless no-op: it means a provider was registered and will
        // never be reachable, and the manifest will not mention it.
        let err = compose(vec![Box::new(Silent)]).unwrap_err();
        assert!(
            matches!(err, RegistryError::DeclaresNothing { .. }),
            "got {err:?}"
        );
        assert!(err.to_string().contains("silent"));
    }

    #[test]
    fn a_non_canonical_protocol_id_fails_composition_rather_than_panicking() {
        // `ProtocolDescriptor::new` validates; this is where the process finds
        // out, with the owning extension named.
        let err = compose(vec![Box::new(Fake::new(
            "git",
            "Not Canonical",
            "git.thing",
        ))])
        .unwrap_err();
        assert!(
            matches!(err, RegistryError::InvalidDeclaration { .. }),
            "got {err:?}"
        );
        assert!(err.to_string().contains("git"));
    }

    #[tokio::test]
    async fn a_declared_wire_dispatches_and_an_undeclared_one_falls_through() {
        // This used to assert the namespace strip — the wire was
        // `extension.<something>` and the extension was handed the part after
        // it. There is no strip now: the wire is the protocol id, so what the
        // extension receives is exactly what it declared.
        let registry = compose(vec![Box::new(Fake::new(
            "claude_code",
            "claude-code.read",
            "claude-code.read",
        ))])
        .unwrap();

        assert!(
            registry
                .dispatch("claude-code.read", Value::Null)
                .await
                .is_some(),
            "a declared wire type must dispatch"
        );
        assert!(
            registry.dispatch("git.status", Value::Null).await.is_none(),
            "an undeclared wire type must fall through, not be swallowed"
        );
    }

    #[test]
    fn core_units_are_advertised_beside_the_extensions() {
        // The two halves are one manifest. An agent that serves `session.create`
        // itself and `git.status` through an extension offers both, and a peer
        // resolving against it must see both — otherwise the core half is
        // invisible even though it is the half every agent has.
        let registry = compose_with_core(
            vec![Box::new(Fake::new("git", "git.status", "git.status"))],
            vec![core("session.create", "agent.session.create")],
        )
        .unwrap();

        let manifest = registry.manifest();
        assert!(manifest.offers(&ProtocolId::new("session.create").unwrap()));
        assert!(manifest.offers(&ProtocolId::new("git.status").unwrap()));
    }

    #[test]
    fn an_agent_with_no_core_units_still_composes() {
        // `DeclaresNothing` is about an *extension* that serves nothing — a
        // provider that was registered and is unreachable. Having no core units
        // is a different claim: the agent serves only what its extensions
        // declare, which is what a stripped-down build looks like.
        let registry =
            compose(vec![Box::new(Fake::new("git", "git.status", "git.status"))]).unwrap();

        let manifest = registry.manifest();
        assert!(!manifest.is_empty());
        assert!(manifest.offers(&ProtocolId::new("git.status").unwrap()));
        // Nothing was passed for the core half, so nothing is claimed for it.
        assert!(!manifest.offers(&ProtocolId::new("session.create").unwrap()));
    }

    #[test]
    fn a_core_unit_claiming_an_extension_wire_type_is_refused_and_both_are_named() {
        // Invisible in production and impossible to debug from a symptom: the
        // extension's route is in `routes`, `CORE_WIRES` answers the membership
        // test first, so the message reaches the core handler and the
        // extension's is dead — with its other wire types still working, so
        // nothing looks broken enough to investigate.
        let err = compose_with_core(
            vec![Box::new(Fake::new("git", "git.status", "shared.thing"))],
            vec![core("session.create", "shared.thing")],
        )
        .unwrap_err();

        assert!(
            matches!(err, RegistryError::DuplicateCoreWireType { .. }),
            "got {err:?}"
        );
        let text = err.to_string();
        assert!(text.contains("git"), "must name the extension: {text}");
        assert!(
            text.contains("session.create"),
            "must name the core unit: {text}"
        );
        assert!(
            text.contains("shared.thing"),
            "must name the wire type: {text}"
        );
    }

    #[test]
    fn two_core_units_claiming_one_wire_type_are_refused() {
        // The core half is a list like any other, and a copy-paste that leaves
        // the same wire type on two units would route to whichever arm came
        // first in the generated match — silently, since both compile.
        let err = compose_with_core(
            Vec::new(),
            vec![
                core("session.create", "server.thing"),
                core("session.kill", "server.thing"),
            ],
        )
        .unwrap_err();

        assert!(
            matches!(err, RegistryError::DuplicateCoreWireType { .. }),
            "got {err:?}"
        );
    }

    #[test]
    fn one_unit_on_two_transports_composes_and_keeps_both_wire_types() {
        // The agent's own dispatchers are one list per transport, and this is
        // what the union of them looks like: the same unit arriving twice, once
        // per path. Refusing it would make the agent refuse to start over a
        // unit it serves correctly, which is why the check compares units and
        // not wire types alone.
        let registry = compose_with_core(
            Vec::new(),
            vec![
                core("session.capture-preview", "agent.session.capture-preview"),
                core("session.capture-preview", "agent.session.capture-preview"),
            ],
        )
        .unwrap();

        let manifest = registry.manifest();
        let id = ProtocolId::new("session.capture-preview").unwrap();
        assert!(manifest.offers(&id));
        let support = &manifest.protocols[&id];
        assert_eq!(
            support.wire,
            vec!["agent.session.capture-preview".to_string()],
            "one wire, named once even though two paths serve it"
        );
    }

    #[test]
    fn the_agent_composes_the_units_it_actually_serves() {
        // The real composition, not a pair of `core(…)` stand-ins: the two
        // invocations that dispatch the agent's own handlers, unioned the way
        // `main` does. It fails if either list grows a unit the other cannot be
        // composed with — which is how the `session.capture_preview` overlap
        // was found.
        let core = crate::connection::core_descriptors().unwrap();
        let p2p = crate::server::websocket::p2p_descriptors().unwrap();
        let mut served = core.clone();
        served.extend(p2p.clone());

        let registry = compose_with_core(Vec::new(), served).unwrap();
        let manifest = registry.manifest();

        // The core and peer-to-peer lists share ten ids (`session.create`,
        // `session.kill`, `session.capture-preview`, `session.capture` /
        // `session.input` since #4860, `session.metadata.get` /
        // `session.metadata.update` since #2789, `session.metadata.patch` since
        // #4007, `session.list` since #565,
        // where the Server-hosted MCP node tools ask the Agent over the control
        // channel for the same answer a direct client gets over P2P, and
        // `mcp.tool.call` since #3778: a contributed Tool is invoked on both
        // the Server-relayed and direct management surfaces), so the union is
        // one entry per id — the derived assertion below states that relation.
        //
        // Spelled as a number on purpose: adding a unit should make someone read
        // this line, and the failure of a relaxed assertion is indistinguishable
        // from a unit that was never wired up.
        assert_eq!(
            manifest.protocols.len(),
            core.len() + p2p.len() - 17,
            "the union is by id, so the 17 shared units (10 baseline + 7 #4930 mount units) are counted once"
        );
        // The literal count is unchanged by #565: `session.list` was already in
        // the peer-to-peer list, so adding its control-channel arm grows both
        // `core` and the overlap by one. It is asserted separately so a change
        // that silently drops or invents a unit still fails loudly.
        //
        // `session.list` did *not* become a new capability here: it answers the
        // same `SessionListResponse` question on both transports, which is why
        // the id is shared and the wire name is the same.
        //
        // Both this and the derived count above have moved more than once, which
        // is the argument for keeping the two together: the derived one catches
        // a wiring mistake, the literal one makes every deliberate change to the
        // surface say so out loud.
        //
        // The last move was down, and it is #953 rather than a unit going
        // missing: `agent.keepalive.ping` left the peer-to-peer list and
        // `server.agent.heartbeat` left the core one, because a control wire is
        // not a unit and a manifest does not describe one. The surface is what
        // this agent is *asked* for; a heartbeat is not asked for.
        //
        // Then up by one, for `agent.p2p.grant` (#1013). It is asked for — the
        // Server asks this agent to honour a P2P credential, and that arrives on
        // the core transport like every other command — but it is the first unit
        // on this surface whose caller is the *Server* rather than a client. The
        // authority it carries is the reason it had to be declared rather than
        // squeezed in: a credential the manifest does not describe is a
        // credential the composition cannot be checked against.
        //
        // Up again for `agent.session.processes` (#2514): a read-only,
        // Session-scoped observation the Server asks this Agent for on behalf of
        // a browser. It is not a new capability surface — it is the Agent
        // answering a question only it can answer.
        // Down by one for #170: the three attach-scoped env units
        // (`env.apply`, `env.unset`, `env.query`) left this surface and the two
        // binding units (`session.env.binding.get|set`) arrived. The binding is
        // Session state, so it is asked for by Session name; the removed units
        // were client-attachment state.
        // Up by two for #2789: `session.metadata.get` / `session.metadata.update`
        // are served on both sockets, because the Agent is the owner whether a
        // browser reads through the Server or directly over P2P.
        // Up by five for #3124: the Sandbox context capability adds context,
        // preflight, enter and the two focus transitions. The Agent owns the
        // active-Pane observation and the one Enter mutation.
        // Up by three for #3407: the managed Workspace inventory, idempotent
        // create and explicit delete are Agent-owned resources the Server asks
        // this Agent about; the registry remains the Agent's authority.
        // Down by two for #3440: `agent.p2p.grant` left with the per-attach
        // credential model, and `server.image.access` left with it — image
        // blobs are read with the Server Token as a bearer credential rather
        // than through an access-grant wire.
        // Up by one for #3778: `mcp.tool.call` is served on both sockets,
        // because the owning Agent executes a contributed Tool whether the
        // Server relayed the call or a direct management client made it.
        // Up by one for #3796: `agent.session.sandbox.image-prepare` is the
        // explicit, user-authorized cache action the Server forwards for one
        // current Session. It prepares one already-cataloged identity and
        // never starts a download from an observation read.
        // Up by one for #4007: `session.metadata.patch` is the partial-update
        // sibling of the two metadata units, served on both sockets because
        // the Agent resolves the patch at the one owner either way.
        // Up by one for #4768: `agent.mcp.skill.fetch` lets the Server ask the
        // owning Agent for the exact approved product-Skill package it
        // announced. The bytes belong to the capability owner that executes
        // here, so the owner is asked directly; the Server verifies identity,
        // digest and shape before it publishes on that owner's behalf.
        // Up by one for #4711: `agent.session.env.effective.get` answers a
        // value-free observation of what one Session actually holds.
        // Up by two for #4860: `agent.session.capture` / `agent.session.input`
        // are served on both sockets, because the Agent owns the active-pane
        // snapshot and the Session writer whether the Server relayed the call
        // or a direct management client made it.
        // Up by three for #4887: `agent.session.image.{mount,unmount,mounts}`
        // expose temporary read-only EROFS mounts and Session-scoped usage
        // observation through the Agent's shared MountManager.
        // Up by one for #4869: `agent.directory.list` is the explicit-Agent,
        // bounded immediate-children listing the Server relays for Project
        // Existing Locations. It has no Session scope, so only the core
        // socket serves it.
        // Up by four for #4930: `agent.image.{mount,unmount,mounts,operation}`
        // expose the Agent-wide shared physical image mount pool, Agent-owned
        // virtual aliases, and persisted operation readback on both the core
        // control channel and direct P2P management socket.
        // Up by three for #3807: `agent.timer.{apply,reconcile,status}` own
        // Agent-side Timer desired/tombstone convergence and live observation.
        // Up by three for #3809: `agent.timer.{executors,run-now,cancel-run}`
        // expose the canonical Executor Registry and Run Manager controls.
        // Up by one for #5675: `agent.timer.keep-session` atomically detaches
        // managed Session lifecycle and fences auto-reclaim.
        // Up by two for #5773: `agent.timer.{run-timeline,run-log}` serve
        // Agent-local Run Timeline and on-demand paginated Execution Logs.
        // Up by three for #4851: `agent.telemetry.{apply,snapshot,status}` own
        // dynamic policy reconciliation and backend-free cumulative snapshots.
        // Up by twenty-two for #3251: twelve `agent.skills.*` units and ten
        // `agent.mcp-config.*` units serve strictly separate Skills and MCP
        // configuration management domains over the core control channel.
        // Up by four for #5787: `agent.location.{observe,worktree.list,worktree.create,worktree.remove}`
        // serve unified Project Location observation and 4-gate Git worktree lifecycle.
        // Up by six for #5835: `agent.agy-account.{login-start,login-complete,login-cancel,host-status,export-host-bundle,activate}`
        // serve Server-managed AGY multi-account login, host observation/sync, and activation.
        // Up by four for #5893: `agent.memory.{status,sync,search,retrieve}`
        // serve the Agent-owned Memory Runtime P2a host over canonical ExtensionCommandResponse<T>.
        // Up by four for #5894: `agent.memory.record.{stage,promote,resolve,retract}`
        // serve curated Memory record mutations with fail-closed validation and FTS5 sync.
        assert_eq!(
            manifest.protocols.len(),
            108,
            "the surface is {:?}",
            manifest.protocols.keys().collect::<Vec<_>>()
        );

        // Served on both sockets: one unit, and now **one wire name** too.
        //
        // It used to be two — `server.session.create` for the relay and
        // `session.create` for the direct path — because the wire was named
        // after whoever sent it. The handler is the agent either way, so both
        // became `agent.session.create` and the name stopped being a way to
        // tell the transports apart. It should not have been one: which socket
        // a message arrived on is a transport fact, and the design says the
        // wire is the protocol's projection, not its routing.
        let both = ProtocolId::new("agent.session.create").unwrap();
        assert!(manifest.offers(&both));
        assert_eq!(
            manifest.protocols[&both].wire,
            vec!["agent.session.create".to_string()],
            "one protocol, one name, two sockets"
        );

        // #5546 adds exact-command receipt readback to the Server control
        // channel. Direct management clients cannot query these private ACKs.
        let receipt = ProtocolId::new("agent.session.create-receipt").unwrap();
        assert!(core.iter().any(|unit| unit.id == receipt));
        assert!(!p2p.iter().any(|unit| unit.id == receipt));
        assert_eq!(
            manifest.protocols[&receipt].versions,
            vec![ContractVersion::V1]
        );
        assert_eq!(manifest.protocols[&receipt].wire, vec![receipt.as_str()]);

        // Served only on the agent's own socket.
        assert!(manifest.offers(&ProtocolId::new("agent.terminal.input").unwrap()));
        assert!(manifest.offers(&ProtocolId::new("agent.file.read").unwrap()));
        // Served only on the server connection.
        assert!(manifest.offers(&ProtocolId::new("agent.env.write").unwrap()));
        assert!(manifest.offers(&ProtocolId::new("agent.session.env.binding.get").unwrap()));
        assert!(manifest.offers(&ProtocolId::new("agent.session.env.binding.set").unwrap()));
        assert!(manifest.offers(&ProtocolId::new("agent.session.env.effective.get").unwrap()));
    }

    struct EnvContribFake {
        name: &'static str,
        unit: &'static str,
        wire: &'static str,
        contribution: nession_common::extension::ExtensionSessionEnvContribution,
    }

    #[async_trait]
    impl AgentExtension for EnvContribFake {
        fn name(&self) -> &'static str {
            self.name
        }

        fn descriptors(&self) -> Result<Vec<ProtocolDescriptor>, IdentityError> {
            Ok(vec![ProtocolDescriptor {
                id: ProtocolId::new(self.unit)?,
                owner: self.name,
                lifecycle: nession_protocol::Lifecycle::Active,
                contracts: vec![ContractDescriptor {
                    version: ContractVersion::new(1)?,
                    wire: vec![self.wire.to_string()],
                }],
            }])
        }

        async fn handle_command(&self, _command: &str, _payload: Value) -> anyhow::Result<Value> {
            Ok(serde_json::json!({}))
        }

        fn session_env_contribution(
            &self,
        ) -> nession_common::extension::ExtensionSessionEnvContribution {
            self.contribution.clone()
        }
    }

    #[test]
    fn sc02_extension_env_contributions_compile_coalesce_and_reject_conflicts() {
        use nession_common::extension::{
            ExtensionNativeEnvDefault, ExtensionSessionEnvContribution, ExtensionUserEnvConfig,
        };

        let ext_a = EnvContribFake {
            name: "ext_a",
            unit: "agent.ext-a.ping",
            wire: "agent.ext-a.ping",
            contribution: ExtensionSessionEnvContribution {
                config_namespace: Some("EXTA".to_string()),
                native_defaults: vec![
                    ExtensionNativeEnvDefault {
                        key: "SHARED_NATIVE_FLAG".to_string(),
                        value: "1".to_string(),
                        description: "shared default".to_string(),
                        required_prestart: true,
                    },
                    ExtensionNativeEnvDefault {
                        key: "EXTA_ONLY_FLAG".to_string(),
                        value: "yes".to_string(),
                        description: "ext_a default".to_string(),
                        required_prestart: false,
                    },
                ],
                user_configs: vec![ExtensionUserEnvConfig {
                    key: "NESSION_EXTA_PROFILE".to_string(),
                    value_type: ExtensionEnvValueType::OpaqueString,
                    sensitivity: ExtensionEnvSensitivity::NonSecret,
                    description: "profile selector".to_string(),
                }],
            },
        };
        let ext_b = EnvContribFake {
            name: "ext_b",
            unit: "agent.ext-b.ping",
            wire: "agent.ext-b.ping",
            contribution: ExtensionSessionEnvContribution {
                config_namespace: Some("EXTB".to_string()),
                native_defaults: vec![ExtensionNativeEnvDefault {
                    key: "SHARED_NATIVE_FLAG".to_string(),
                    value: "1".to_string(),
                    description: "identical shared default".to_string(),
                    required_prestart: false,
                }],
                user_configs: vec![],
            },
        };

        let reg =
            ExtensionRegistry::new("test-agent", vec![Box::new(ext_a), Box::new(ext_b)], vec![])
                .expect("valid non-conflicting contributions must compose");
        let catalog = reg.session_env_catalog();
        assert_eq!(catalog.namespaces.get("EXTA"), Some(&"ext_a"));
        assert_eq!(catalog.namespaces.get("EXTB"), Some(&"ext_b"));
        let shared = catalog
            .native_defaults
            .iter()
            .find(|d| d.key == "SHARED_NATIVE_FLAG")
            .expect("coalesced shared default");
        assert_eq!(shared.owners, vec!["ext_a", "ext_b"]);
        assert!(shared.required_prestart);
        assert!(
            std::env::var("SHARED_NATIVE_FLAG").is_err(),
            "compiling contributions must never mutate process-global env"
        );

        // Conflicting native default value from two extensions must reject deterministically.
        let conflict_a = EnvContribFake {
            name: "ext_a",
            unit: "agent.ext-a.ping",
            wire: "agent.ext-a.ping",
            contribution: ExtensionSessionEnvContribution {
                config_namespace: None,
                native_defaults: vec![ExtensionNativeEnvDefault {
                    key: "CONFLICT_TOOL_FLAG".to_string(),
                    value: "1".to_string(),
                    description: "a".to_string(),
                    required_prestart: true,
                }],
                user_configs: vec![],
            },
        };
        let conflict_b = EnvContribFake {
            name: "ext_b",
            unit: "agent.ext-b.ping",
            wire: "agent.ext-b.ping",
            contribution: ExtensionSessionEnvContribution {
                config_namespace: None,
                native_defaults: vec![ExtensionNativeEnvDefault {
                    key: "CONFLICT_TOOL_FLAG".to_string(),
                    value: "0".to_string(),
                    description: "b".to_string(),
                    required_prestart: true,
                }],
                user_configs: vec![],
            },
        };
        let err = ExtensionRegistry::new(
            "test-agent",
            vec![Box::new(conflict_a), Box::new(conflict_b)],
            vec![],
        )
        .expect_err("conflicting native defaults must fail composition");
        assert!(matches!(
            err,
            RegistryError::ConflictingNativeEnvDefault { .. }
        ));

        // Protected runtime keys and mislabelled NESSION_* native defaults must reject.
        for bad_key in [
            "TMUX",
            "ZDOTDIR",
            "NESSION_RUNTIME_FOO",
            "NESSION_MCP_TOKEN",
            "TERM",
        ] {
            let bad = EnvContribFake {
                name: "bad_ext",
                unit: "agent.bad.ping",
                wire: "agent.bad.ping",
                contribution: ExtensionSessionEnvContribution {
                    config_namespace: None,
                    native_defaults: vec![ExtensionNativeEnvDefault {
                        key: bad_key.to_string(),
                        value: "x".to_string(),
                        description: "bad".to_string(),
                        required_prestart: false,
                    }],
                    user_configs: vec![],
                },
            };
            let err = ExtensionRegistry::new("test-agent", vec![Box::new(bad)], vec![])
                .expect_err("protected key must be rejected");
            assert!(
                matches!(err, RegistryError::ProtectedRuntimeEnvKey { .. }),
                "expected ProtectedRuntimeEnvKey for {bad_key}, got {err:?}"
            );
        }

        // Duplicate namespace across two extensions must reject.
        let ns_a = EnvContribFake {
            name: "ext_a",
            unit: "agent.ext-a.ping",
            wire: "agent.ext-a.ping",
            contribution: ExtensionSessionEnvContribution {
                config_namespace: Some("AGY".to_string()),
                native_defaults: vec![],
                user_configs: vec![],
            },
        };
        let ns_b = EnvContribFake {
            name: "ext_b",
            unit: "agent.ext-b.ping",
            wire: "agent.ext-b.ping",
            contribution: ExtensionSessionEnvContribution {
                config_namespace: Some("AGY".to_string()),
                native_defaults: vec![],
                user_configs: vec![],
            },
        };
        let ns_err =
            ExtensionRegistry::new("test-agent", vec![Box::new(ns_a), Box::new(ns_b)], vec![])
                .expect_err("duplicate namespace must be rejected");
        assert!(matches!(
            ns_err,
            RegistryError::DuplicateEnvNamespace { .. }
        ));
    }
}
