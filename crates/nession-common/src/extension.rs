use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use nession_protocol::{IdentityError, ProtocolDescriptor};
use serde_json::Value;

use crate::session_activity::SessionActivityProvider;

/// Host-injected durable storage context for one embedded runtime extension (#5238).
///
/// The host allocates `$NESSION_HOME/{agent,server}/plugins/<stable-identity>/`
/// from the extension's authoritative registration identity before startup and
/// injects this typed handle directly into the extension constructor — never
/// via shell ENV or an externally supplied path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionContext {
    identity: String,
    data_dir: PathBuf,
}

impl ExtensionContext {
    /// Construct a host-injected context. Callers should obtain this through
    /// [`crate::paths::ExtensionDataRootAllocator`] so identity validation,
    /// collision checks, ownership verification, and `0700` permissions are
    /// enforced once.
    pub fn new(identity: impl Into<String>, data_dir: impl Into<PathBuf>) -> Self {
        Self {
            identity: identity.into(),
            data_dir: data_dir.into(),
        }
    }

    /// Stable authoritative registration identity (e.g. `"agy"`).
    pub fn identity(&self) -> &str {
        &self.identity
    }

    /// Private durable data root allocated for this extension (`0700`).
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
}

/// Sensitivity classification for a user-configurable plugin ENV variable (#5238).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionEnvSensitivity {
    /// Non-secret configuration or opaque selector (e.g. `NESSION_AGY_ACCOUNT`).
    NonSecret,
    /// Secret material; never logged or exposed in non-redacted metadata.
    Secret,
}

/// Value type hint for a user-configurable plugin ENV variable (#5238).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionEnvValueType {
    OpaqueString,
    Boolean,
    Enum,
}

/// A vendor/native tool default environment variable contributed to every newly
/// created Nession Session (#5238).
///
/// Vendor-owned variable names (e.g. `AGY_CLI_FORCE_FILE_TOKEN_STORAGE`) keep
/// their upstream names and are never mislabelled as `NESSION_*` config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionNativeEnvDefault {
    pub key: String,
    pub value: String,
    pub description: String,
    /// When `true`, this default participates in the pre-start / required
    /// future-pane Session environment contract (no legacy post-start `export`
    /// fallback).
    pub required_prestart: bool,
}

/// A user-configurable plugin-owned variable under `NESSION_<NAMESPACE>_<KEY>`
/// (#5238).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionUserEnvConfig {
    pub key: String,
    pub value_type: ExtensionEnvValueType,
    pub sensitivity: ExtensionEnvSensitivity,
    pub description: String,
}

/// Declarative Session environment contribution from an [`AgentExtension`]
/// (#5238).
///
/// Listing contributions performs no async I/O and mutates no process or
/// filesystem state. Registration is independent of whether a vendor CLI
/// binary is installed on the host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtensionSessionEnvContribution {
    /// Explicit stable uppercase namespace segment (e.g. `"AGY"` for
    /// `NESSION_AGY_*`). Required whenever `user_configs` is non-empty.
    pub config_namespace: Option<String>,
    /// Native tool defaults contributed to every newly created Session.
    pub native_defaults: Vec<ExtensionNativeEnvDefault>,
    /// User-configurable plugin variables under `NESSION_<NAMESPACE>_<KEY>`.
    pub user_configs: Vec<ExtensionUserEnvConfig>,
}

/// Read-only pre-start Session context handed to an extension's optional
/// [`AgentExtension::prepare_session_env`] hook (#5238).
#[derive(Debug, Clone)]
pub struct SessionEnvPrepareRequest {
    pub session_name: String,
    pub session_instance_id: String,
    pub working_dir: String,
    pub is_sandbox: bool,
    /// Effective environment values resolved prior to RuntimeControls
    /// (sanitized baseline < image defaults < plugin defaults < explicit
    /// Session overlay).
    pub effective_env: BTreeMap<String, String>,
    /// Keys explicitly set by the Session's user ENV overlay; derived plugin
    /// variables must not silently override unrelated user-owned keys.
    pub user_overlay_keys: Vec<String>,
}

/// Derived pre-start environment variables returned by
/// [`AgentExtension::prepare_session_env`] (#5238).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionEnvPrepareOutcome {
    /// Additional derived `(KEY, VALUE)` pairs validated by the host before
    /// shell launch.
    pub derived_env: Vec<(String, String)>,
    /// Derived keys that must succeed in the pre-start / future-pane contract.
    pub required_keys: Vec<String>,
}

/// How a provider asks the runtime to schedule one of its Protocol Units
/// (#974).
///
/// This is deliberately **not** part of [`ProtocolDescriptor`]: a descriptor is
/// the consumer-visible contract, and scheduling is provider/runtime
/// implementation. Declaring it beside `descriptors()` keeps the contract
/// unchanged while making a mutation's lane a provider statement rather than a
/// host-side guess about a wire's spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionUnitPolicy {
    /// Read-only: admitted to the runtime's bounded query lane.
    Query,
    /// A mutation of the Session named by the request's `session` field:
    /// serialized behind that Session's key, never interleaved with another
    /// mutation of it.
    SessionMutation,
}

/// Agent-side extension: provides one or more Protocol Units, and serves them
/// when the server relays a call.
///
/// ## Why this declares descriptors and not message types
///
/// It used to expose `message_types() -> &'static [&'static str]`, and the
/// registry built its routing table from that list while the provider's own
/// `handle_command` matched on *separately written* suffixes. Nothing tied the
/// two together: a provider could advertise a message type it never handled, or
/// handle one it never advertised, and no check existed because there was no
/// single source to check against.
///
/// Declaring [`ProtocolDescriptor`]s removes the failure rather than detecting
/// it. The registry derives the wire routes **from these declarations**, so the
/// advertised set and the routed set are the same list by construction — there
/// is no second list to drift from.
///
/// ## Why it is fallible
///
/// A provider that cannot name its own contracts is a composition mistake, and
/// the design asks for it to fail there (`invalid manifest declaration ->
/// error`) rather than panic in whichever thread happened to build the registry.
#[async_trait]
pub trait AgentExtension: Send + Sync {
    /// Unique extension name (e.g. `"git"`), used to attribute declarations in
    /// composition errors.
    fn name(&self) -> &'static str;

    /// The Protocol Units this extension provides.
    fn descriptors(&self) -> Result<Vec<ProtocolDescriptor>, IdentityError>;

    /// Units whose scheduling differs from the read-only default (#974).
    ///
    /// Each entry must name a wire this extension declares; the registry
    /// refuses a policy for a unit the provider does not serve. An omitted unit
    /// keeps the runtime's read-only default, which is what every existing
    /// provider relies on.
    fn execution_policies(&self) -> Vec<(&'static str, ExtensionUnitPolicy)> {
        Vec::new()
    }

    /// Serve one call. `command` is the wire message type **verbatim** — the
    /// wire *is* the protocol id, so there is no namespace left to strip and
    /// the registry passes `msg_type` through unchanged.
    async fn handle_command(&self, command: &str, payload: Value) -> anyhow::Result<Value>;

    /// This extension's optional Session Activity contribution (#3800).
    ///
    /// Activity is deliberately **not** a Protocol Unit and not a
    /// `handle_command` arm: it is an Agent-local observation the coordinator
    /// aggregates, not a caller-triggered request. Returning `None` (the
    /// default) says this capability interprets no workload; it is not an
    /// obligation to implement a no-op probe.
    ///
    /// The returned provider is cheap to clone (an `Arc` to the extension's
    /// own observation source) so the Agent can compose it beside the routing
    /// registry without splitting ownership of the extension.
    fn session_activity_provider(&self) -> Option<Arc<dyn SessionActivityProvider>> {
        None
    }

    /// Declarative Session environment defaults and user-configurable plugin
    /// variable declarations (#5238). Default is empty so existing extensions
    /// keep prior behavior untouched.
    fn session_env_contribution(&self) -> ExtensionSessionEnvContribution {
        ExtensionSessionEnvContribution::default()
    }

    /// Narrowly scoped pre-start Session environment preparation hook (#5238).
    ///
    /// Runs once before `new-session` when creating a new Session. May return
    /// typed derived ENV or fail closed with a redacted error before user code
    /// starts. Never called on Session attach.
    fn prepare_session_env(
        &self,
        _request: &SessionEnvPrepareRequest,
    ) -> anyhow::Result<SessionEnvPrepareOutcome> {
        Ok(SessionEnvPrepareOutcome::default())
    }
}

#[async_trait]
impl<T: AgentExtension + ?Sized> AgentExtension for Arc<T> {
    fn name(&self) -> &'static str {
        (**self).name()
    }

    fn descriptors(&self) -> Result<Vec<ProtocolDescriptor>, IdentityError> {
        (**self).descriptors()
    }

    fn execution_policies(&self) -> Vec<(&'static str, ExtensionUnitPolicy)> {
        (**self).execution_policies()
    }

    async fn handle_command(&self, command: &str, payload: Value) -> anyhow::Result<Value> {
        (**self).handle_command(command, payload).await
    }

    fn session_activity_provider(&self) -> Option<Arc<dyn SessionActivityProvider>> {
        (**self).session_activity_provider()
    }

    fn session_env_contribution(&self) -> ExtensionSessionEnvContribution {
        (**self).session_env_contribution()
    }

    fn prepare_session_env(
        &self,
        request: &SessionEnvPrepareRequest,
    ) -> anyhow::Result<SessionEnvPrepareOutcome> {
        (**self).prepare_session_env(request)
    }
}
