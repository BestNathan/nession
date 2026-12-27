//! Canonical Telemetry Capability domain model (`#4851`):
//! - Built-in immutable `ClassMetadata` catalog (`runtime`, `business`)
//! - Reusable named `NamedPolicy` objects with stable `PolicyId` and revision
//! - Reusable typed `DestinationSpec` (`Memory`, `OtlpHttp`, `Sqlite`)
//! - `TelemetryConfigDocument` with global bindings and per-node overrides
//! - Impact analysis, deletion guards, SSRF/loop security checks, and safe probe

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::config::{
    AuthMaterial, CanonicalEndpoint, DeliveryMode, DestinationId, DestinationLimits,
    MetricTemporality, OtlpHttpConfig, SdkLimits,
};
use crate::diagnostics::sanitize_endpoint;
use crate::error::TelemetryError;
use crate::identity::{is_valid_dotted_ident, Signal, SignalSet, TelemetryClass};

/// Built-in immutable metadata describing a supported [`TelemetryClass`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassMetadata {
    pub id: String,
    pub display_name: String,
    pub description: String,
}

/// Return the canonical built-in Telemetry Class catalog.
///
/// Users cannot create arbitrary Classes; unknown Classes fail validation.
pub fn builtin_classes() -> Vec<ClassMetadata> {
    vec![
        ClassMetadata {
            id: TelemetryClass::RUNTIME_STR.to_owned(),
            display_name: "Runtime".to_owned(),
            description: "Platform operational state, transport, and performance signals."
                .to_owned(),
        },
        ClassMetadata {
            id: TelemetryClass::BUSINESS_STR.to_owned(),
            display_name: "Business".to_owned(),
            description:
                "Durable workload, usage, work interval, and engineering efficiency facts."
                    .to_owned(),
        },
    ]
}

/// Check whether `class` is a built-in supported Telemetry Class.
pub fn is_builtin_class(class: &TelemetryClass) -> bool {
    matches!(
        class.as_str(),
        TelemetryClass::RUNTIME_STR | TelemetryClass::BUSINESS_STR
    )
}

/// Validated reusable Policy identifier.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PolicyId(String);

impl PolicyId {
    pub fn parse(raw: impl Into<String>) -> Result<Self, TelemetryError> {
        let s = raw.into();
        if s.len() > 64 || !is_valid_dotted_ident(&s) {
            return Err(TelemetryError::InvalidPolicy {
                class: s,
                reason: "policy id must match [a-z][a-z0-9._-]{0,63}".to_owned(),
            });
        }
        Ok(Self(s))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PolicyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Reusable named Policy bound to one or more Telemetry Classes (and optionally
/// shared across multiple Classes or left unused).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedPolicy {
    pub id: PolicyId,
    pub name: String,
    #[serde(default = "default_revision_one")]
    pub revision: u64,
    pub enabled: bool,
    pub local_snapshot: bool,
    pub interval: Duration,
    pub delivery: DeliveryMode,
    pub temporality: MetricTemporality,
    pub signals: SignalSet,
    pub destinations: Vec<DestinationId>,
    /// Optional bounded scope filter. Incompatible filters targeting the same
    /// destination on one node are rejected rather than silently merged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_filter: Option<Vec<String>>,
}

fn default_revision_one() -> u64 {
    1
}

impl NamedPolicy {
    pub fn new(id: PolicyId, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            revision: 1,
            enabled: true,
            local_snapshot: true,
            interval: Duration::from_secs(30),
            delivery: DeliveryMode::BestEffort,
            temporality: MetricTemporality::Cumulative,
            signals: SignalSet::ALL,
            destinations: Vec::new(),
            scope_filter: None,
        }
    }

    pub fn disabled(id: PolicyId, name: impl Into<String>) -> Self {
        Self {
            enabled: false,
            local_snapshot: false,
            ..Self::new(id, name)
        }
    }

    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn with_local_snapshot(mut self, local_snapshot: bool) -> Self {
        self.local_snapshot = local_snapshot;
        self
    }

    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }

    pub fn with_delivery(mut self, delivery: DeliveryMode) -> Self {
        self.delivery = delivery;
        self
    }

    pub fn with_temporality(mut self, temporality: MetricTemporality) -> Self {
        self.temporality = temporality;
        self
    }

    pub fn with_signals(mut self, signals: SignalSet) -> Self {
        self.signals = signals;
        self
    }

    pub fn with_destinations(
        mut self,
        destinations: impl IntoIterator<Item = DestinationId>,
    ) -> Self {
        self.destinations = destinations.into_iter().collect();
        self
    }

    pub fn with_scope_filter(mut self, scopes: impl IntoIterator<Item = String>) -> Self {
        let mut s: Vec<String> = scopes.into_iter().collect();
        s.sort();
        s.dedup();
        self.scope_filter = Some(s);
        self
    }

    pub fn normalized_scope_filter(&self) -> Option<BTreeSet<String>> {
        self.scope_filter
            .as_ref()
            .map(|list| list.iter().cloned().collect())
    }
}

/// Typed configuration for a SQLite persistence destination.
///
/// Only structured built-in tables are allowed; never accepts arbitrary SQL or
/// executables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqliteDestinationConfig {
    pub signals: SignalSet,
    pub retention_secs: u64,
    pub max_bytes: u64,
    pub max_metric_snapshots: usize,
    pub enable_metric_snapshots: bool,
}

impl Default for SqliteDestinationConfig {
    fn default() -> Self {
        Self {
            signals: SignalSet::LOGS,
            retention_secs: 7 * 24 * 3600,
            max_bytes: 256 * 1024 * 1024,
            max_metric_snapshots: 5_000,
            enable_metric_snapshots: false,
        }
    }
}

impl SqliteDestinationConfig {
    pub fn validate(&self, id: &DestinationId) -> Result<(), TelemetryError> {
        if self.signals.is_empty() {
            return Err(TelemetryError::InvalidDestination {
                id: id.to_string(),
                reason: "SQLite destination must declare at least one signal".to_owned(),
            });
        }
        if self.signals.traces {
            return Err(TelemetryError::InvalidDestination {
                id: id.to_string(),
                reason:
                    "SQLite destination supports logs and/or metrics only; traces are unsupported"
                        .to_owned(),
            });
        }
        if self.retention_secs == 0 || self.retention_secs > 365 * 24 * 3600 {
            return Err(TelemetryError::InvalidDestination {
                id: id.to_string(),
                reason: "retention_secs must be within 1..=31536000".to_owned(),
            });
        }
        if self.max_bytes < 64 * 1024 || self.max_bytes > 100 * 1024 * 1024 * 1024 {
            return Err(TelemetryError::InvalidDestination {
                id: id.to_string(),
                reason: "max_bytes must be within 64KiB..=100GiB".to_owned(),
            });
        }
        if self.enable_metric_snapshots
            && (self.max_metric_snapshots == 0 || self.max_metric_snapshots > 1_000_000)
        {
            return Err(TelemetryError::InvalidDestination {
                id: id.to_string(),
                reason: "max_metric_snapshots must be within 1..=1000000".to_owned(),
            });
        }
        Ok(())
    }
}

/// Secret-free reference to stored authentication credentials for an OTLP
/// destination. Raw secrets are NEVER serialized inside config documents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthSecretRef {
    pub ref_id: String,
    pub scheme: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_name: Option<String>,
    pub configured: bool,
}

/// Serializable, credential-free OTLP HTTP destination specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtlpDestinationSpec {
    pub endpoint: String,
    #[serde(default)]
    pub allow_insecure_loopback: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_ref: Option<AuthSecretRef>,
    pub signals: SignalSet,
    pub temporality: MetricTemporality,
    /// When true, this endpoint represents a durable Nession OTLP receiver
    /// backed by a local WAL spool (at-least-once + commit-before-ACK).
    #[serde(default)]
    pub durable_spool: bool,
    #[serde(default)]
    pub limits: DestinationLimits,
}

impl OtlpDestinationSpec {
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            allow_insecure_loopback: false,
            auth_ref: None,
            signals: SignalSet::ALL,
            temporality: MetricTemporality::Cumulative,
            durable_spool: false,
            limits: DestinationLimits::default(),
        }
    }

    pub fn with_allow_insecure_loopback(mut self, allow: bool) -> Self {
        self.allow_insecure_loopback = allow;
        self
    }

    pub fn with_durable_spool(mut self, durable: bool) -> Self {
        self.durable_spool = durable;
        self
    }

    pub fn with_signals(mut self, signals: SignalSet) -> Self {
        self.signals = signals;
        self
    }

    pub fn with_auth_ref(mut self, auth_ref: AuthSecretRef) -> Self {
        self.auth_ref = Some(auth_ref);
        self
    }

    pub fn to_otlp_http_config(&self, auth: Option<AuthMaterial>) -> OtlpHttpConfig {
        let mut cfg = OtlpHttpConfig::new(&self.endpoint)
            .with_allow_insecure_loopback(self.allow_insecure_loopback)
            .with_signals(self.signals)
            .with_temporality(self.temporality)
            .with_limits(self.limits.clone());
        if let Some(a) = auth {
            cfg = cfg.with_auth(a);
        }
        cfg
    }
}

/// Serializable, reusable Destination specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DestinationSpecKind {
    Memory { max_entries: usize },
    OtlpHttp(OtlpDestinationSpec),
    Sqlite(SqliteDestinationConfig),
}

/// Reusable named Destination with stable ID and metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DestinationSpec {
    pub id: DestinationId,
    pub display_name: String,
    pub kind: DestinationSpecKind,
}

impl DestinationSpec {
    pub fn memory(id: DestinationId, display_name: impl Into<String>, max_entries: usize) -> Self {
        Self {
            id,
            display_name: display_name.into(),
            kind: DestinationSpecKind::Memory { max_entries },
        }
    }

    pub fn otlp_http(
        id: DestinationId,
        display_name: impl Into<String>,
        spec: OtlpDestinationSpec,
    ) -> Self {
        Self {
            id,
            display_name: display_name.into(),
            kind: DestinationSpecKind::OtlpHttp(spec),
        }
    }

    pub fn sqlite(
        id: DestinationId,
        display_name: impl Into<String>,
        config: SqliteDestinationConfig,
    ) -> Self {
        Self {
            id,
            display_name: display_name.into(),
            kind: DestinationSpecKind::Sqlite(config),
        }
    }

    pub fn supports_durable(&self) -> bool {
        match &self.kind {
            DestinationSpecKind::Memory { .. } => false,
            DestinationSpecKind::Sqlite(_) => true,
            DestinationSpecKind::OtlpHttp(otlp) => otlp.durable_spool,
        }
    }

    pub fn supports_signal(&self, signal: Signal) -> bool {
        match &self.kind {
            DestinationSpecKind::Memory { .. } => signal == Signal::Metrics,
            DestinationSpecKind::Sqlite(cfg) => cfg.signals.contains(signal),
            DestinationSpecKind::OtlpHttp(cfg) => cfg.signals.contains(signal),
        }
    }
}

/// Binding override for one Telemetry Class on one specific node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum BindingOverride {
    Inherit,
    Override { policy_id: PolicyId },
}

/// Per-node overrides applied on top of global defaults.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NodeTelemetryOverride {
    #[serde(default)]
    pub bindings: BTreeMap<TelemetryClass, BindingOverride>,
    /// Optional per-node destination replacement map (`old_dest_id -> new_dest_id`).
    #[serde(default)]
    pub destination_overrides: BTreeMap<DestinationId, DestinationId>,
}

/// Complete, versioned, secret-free Telemetry configuration document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryConfigDocument {
    pub revision: u64,
    pub enabled: bool,
    #[serde(default)]
    pub policies: BTreeMap<PolicyId, NamedPolicy>,
    #[serde(default)]
    pub destinations: BTreeMap<DestinationId, DestinationSpec>,
    #[serde(default)]
    pub global_bindings: BTreeMap<TelemetryClass, PolicyId>,
    #[serde(default)]
    pub node_overrides: BTreeMap<String, NodeTelemetryOverride>,
    #[serde(default)]
    pub limits: SdkLimits,
}

impl Default for TelemetryConfigDocument {
    /// Safe default: telemetry disabled, built-in classes bound to explicit
    /// disabled/local-safe policies, zero external destinations.
    fn default() -> Self {
        let mut policies = BTreeMap::new();
        let mut global_bindings = BTreeMap::new();
        if let (Ok(rt_id), Ok(biz_id)) = (
            PolicyId::parse("default-runtime"),
            PolicyId::parse("default-business"),
        ) {
            policies.insert(
                rt_id.clone(),
                NamedPolicy::new(rt_id.clone(), "Default Runtime (Local Snapshot)")
                    .with_enabled(true)
                    .with_local_snapshot(true)
                    .with_delivery(DeliveryMode::BestEffort)
                    .with_signals(SignalSet::ALL),
            );
            policies.insert(
                biz_id.clone(),
                NamedPolicy::new(biz_id.clone(), "Default Business (Disabled)")
                    .with_enabled(false)
                    .with_local_snapshot(false)
                    .with_delivery(DeliveryMode::BestEffort)
                    .with_signals(SignalSet::LOGS),
            );
            global_bindings.insert(TelemetryClass::runtime(), rt_id);
            global_bindings.insert(TelemetryClass::business(), biz_id);
        }
        Self {
            revision: 0,
            enabled: false,
            policies,
            destinations: BTreeMap::new(),
            global_bindings,
            node_overrides: BTreeMap::new(),
            limits: SdkLimits::default(),
        }
    }
}

/// Affected scope reported when changing a shared Policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyChangeImpact {
    pub policy_id: PolicyId,
    pub affected_global_classes: Vec<String>,
    pub affected_nodes: Vec<String>,
    pub affected_node_classes: Vec<(String, String)>,
}

/// Compute which classes and nodes are affected by editing `policy_id`.
pub fn policy_change_impact(
    doc: &TelemetryConfigDocument,
    policy_id: &PolicyId,
    known_nodes: &[String],
) -> PolicyChangeImpact {
    let affected_global_classes: Vec<String> = doc
        .global_bindings
        .iter()
        .filter(|(_, pid)| *pid == policy_id)
        .map(|(class, _)| class.to_string())
        .collect();

    let mut all_nodes: BTreeSet<String> = known_nodes.iter().cloned().collect();
    for node_id in doc.node_overrides.keys() {
        all_nodes.insert(node_id.clone());
    }

    let mut affected_nodes = BTreeSet::new();
    let mut affected_node_classes = Vec::new();
    for node_id in all_nodes {
        for class in [TelemetryClass::runtime(), TelemetryClass::business()] {
            let effective = resolve_effective_policy_id(doc, &node_id, &class).map(|(p, _)| p);
            if effective.as_ref() == Some(policy_id) {
                affected_nodes.insert(node_id.clone());
                affected_node_classes.push((node_id.clone(), class.to_string()));
            }
        }
    }

    PolicyChangeImpact {
        policy_id: policy_id.clone(),
        affected_global_classes,
        affected_nodes: affected_nodes.into_iter().collect(),
        affected_node_classes,
    }
}

/// Resolve the single effective `PolicyId` and binding source (`"inherited"`
/// vs `"overridden"`) for `(node_id, class)`.
pub fn resolve_effective_policy_id(
    doc: &TelemetryConfigDocument,
    node_id: &str,
    class: &TelemetryClass,
) -> Option<(PolicyId, &'static str)> {
    if let Some(node_ov) = doc.node_overrides.get(node_id) {
        if let Some(BindingOverride::Override { policy_id }) = node_ov.bindings.get(class) {
            return Some((policy_id.clone(), "overridden"));
        }
    }
    doc.global_bindings
        .get(class)
        .cloned()
        .map(|pid| (pid, "inherited"))
}

/// Reject deleting a Policy while any global binding or node override references it.
pub fn validate_delete_policy(
    doc: &TelemetryConfigDocument,
    policy_id: &PolicyId,
) -> Result<(), TelemetryError> {
    let mut refs = Vec::new();
    for (class, pid) in &doc.global_bindings {
        if pid == policy_id {
            refs.push(format!("global:{class}"));
        }
    }
    for (node_id, ov) in &doc.node_overrides {
        for (class, binding) in &ov.bindings {
            if let BindingOverride::Override { policy_id: pid } = binding {
                if pid == policy_id {
                    refs.push(format!("node:{node_id}:{class}"));
                }
            }
        }
    }
    if !refs.is_empty() {
        return Err(TelemetryError::PolicyInUse {
            policy: policy_id.to_string(),
            references: refs.join(", "),
        });
    }
    Ok(())
}

/// Reject deleting a Destination while any Policy or node destination override references it.
pub fn validate_delete_destination(
    doc: &TelemetryConfigDocument,
    destination_id: &DestinationId,
) -> Result<(), TelemetryError> {
    let mut refs = Vec::new();
    for (pid, policy) in &doc.policies {
        if policy.destinations.contains(destination_id) {
            refs.push(format!("policy:{pid}"));
        }
    }
    for (node_id, ov) in &doc.node_overrides {
        for (from_id, to_id) in &ov.destination_overrides {
            if from_id == destination_id || to_id == destination_id {
                refs.push(format!("node:{node_id}:override:{from_id}->{to_id}"));
            }
        }
    }
    if !refs.is_empty() {
        return Err(TelemetryError::DestinationInUse {
            destination: destination_id.to_string(),
            references: refs.join(", "),
        });
    }
    Ok(())
}

/// Validate a complete [`TelemetryConfigDocument`] including built-in class
/// membership, policy/destination references, SSRF security, and deletion integrity.
pub fn validate_document(
    doc: &TelemetryConfigDocument,
    self_endpoints: &[String],
) -> Result<(), TelemetryError> {
    doc.limits.validate()?;

    if doc.destinations.len() > doc.limits.max_destinations {
        return Err(TelemetryError::LimitExceeded {
            limit: "max_destinations",
            actual: doc.destinations.len(),
            max: doc.limits.max_destinations,
        });
    }

    // Validate destinations and SSRF/loop security rules.
    let mut canonical_otlp_owners: BTreeMap<String, DestinationId> = BTreeMap::new();
    let self_canonical: BTreeSet<String> = self_endpoints
        .iter()
        .filter_map(|raw| canonicalize_endpoint_loose(raw))
        .collect();

    for (map_id, spec) in &doc.destinations {
        if map_id != &spec.id {
            return Err(TelemetryError::InvalidDestination {
                id: map_id.to_string(),
                reason: format!(
                    "map key '{map_id}' does not match destination id '{}'",
                    spec.id
                ),
            });
        }
        if spec.display_name.trim().is_empty()
            || spec.display_name.len() > 120
            || spec.display_name.chars().any(char::is_control)
        {
            return Err(TelemetryError::InvalidDestination {
                id: spec.id.to_string(),
                reason: "display_name must be non-empty printable text within 120 chars".to_owned(),
            });
        }
        match &spec.kind {
            DestinationSpecKind::Memory { max_entries } => {
                if *max_entries == 0 || *max_entries > 10_000 {
                    return Err(TelemetryError::InvalidDestination {
                        id: spec.id.to_string(),
                        reason: "memory max_entries must be within 1..=10000".to_owned(),
                    });
                }
            }
            DestinationSpecKind::Sqlite(sql) => sql.validate(&spec.id)?,
            DestinationSpecKind::OtlpHttp(otlp) => {
                let canonical = validate_destination_security(&spec.id, otlp, &self_canonical)?;
                if let Some(first) =
                    canonical_otlp_owners.insert(canonical.canonical_base.clone(), spec.id.clone())
                {
                    return Err(TelemetryError::EndpointAliasConflict {
                        canonical_endpoint: canonical.sanitized_display,
                        first: first.to_string(),
                        second: spec.id.to_string(),
                        reason:
                            "distinct destination IDs resolve to the same canonical OTLP endpoint"
                                .to_owned(),
                    });
                }
            }
        }
    }

    // Validate policies.
    for (pid, policy) in &doc.policies {
        if pid != &policy.id {
            return Err(TelemetryError::InvalidPolicy {
                class: pid.to_string(),
                reason: format!("map key '{pid}' does not match policy id '{}'", policy.id),
            });
        }
        if policy.name.trim().is_empty()
            || policy.name.len() > 120
            || policy.name.chars().any(char::is_control)
        {
            return Err(TelemetryError::InvalidPolicy {
                class: pid.to_string(),
                reason: "policy name must be non-empty printable text within 120 chars".to_owned(),
            });
        }
        if policy.interval < Duration::from_millis(10)
            || policy.interval > Duration::from_secs(3_600)
        {
            return Err(TelemetryError::InvalidPolicy {
                class: pid.to_string(),
                reason: "policy interval must be within 10ms..=3600s".to_owned(),
            });
        }
        if policy.temporality != MetricTemporality::Cumulative {
            return Err(TelemetryError::IncompatibleRouteMerge {
                destination: policy.id.to_string(),
                reason: format!(
                    "temporality '{}' is not supported by cumulative SDK readers",
                    policy.temporality.as_str()
                ),
            });
        }
        if let Some(filter) = &policy.scope_filter {
            if filter.len() > doc.limits.max_scopes {
                return Err(TelemetryError::LimitExceeded {
                    limit: "max_scopes",
                    actual: filter.len(),
                    max: doc.limits.max_scopes,
                });
            }
            for s in filter {
                if !is_valid_dotted_ident(s) {
                    return Err(TelemetryError::InvalidPolicy {
                        class: pid.to_string(),
                        reason: format!("invalid scope_filter entry '{s}'"),
                    });
                }
            }
        }
        for dest_id in &policy.destinations {
            let Some(dest) = doc.destinations.get(dest_id) else {
                return Err(TelemetryError::UnknownDestination {
                    class: pid.to_string(),
                    destination: dest_id.to_string(),
                });
            };
            if policy.enabled
                && policy.delivery == DeliveryMode::Durable
                && !dest.supports_durable()
            {
                return Err(TelemetryError::IncompatibleRouteMerge {
                    destination: dest_id.to_string(),
                    reason: format!(
                        "policy '{}' requires durable delivery, which destination '{}' does not support",
                        policy.id, dest_id
                    ),
                });
            }
            if policy.enabled {
                for sig in policy.signals.signals() {
                    if !dest.supports_signal(sig) {
                        return Err(TelemetryError::UnsupportedSignal {
                            scope: format!("policy:{}", policy.id),
                            destination: dest_id.to_string(),
                            signal: sig.as_str().to_owned(),
                        });
                    }
                }
            }
        }
    }

    // Validate global bindings: only built-in classes, every built-in class bound.
    for (class, pid) in &doc.global_bindings {
        if !is_builtin_class(class) {
            return Err(TelemetryError::UnknownClass {
                scope: "global_bindings".to_owned(),
                class: class.to_string(),
            });
        }
        if !doc.policies.contains_key(pid) {
            return Err(TelemetryError::UnknownPolicy(pid.to_string()));
        }
    }
    for class in [TelemetryClass::runtime(), TelemetryClass::business()] {
        if !doc.global_bindings.contains_key(&class) {
            return Err(TelemetryError::InvalidPolicy {
                class: class.to_string(),
                reason: "every built-in telemetry class must have exactly one global default policy binding"
                    .to_owned(),
            });
        }
    }

    // Validate node overrides.
    for (node_id, ov) in &doc.node_overrides {
        if node_id.trim().is_empty() || node_id.len() > 128 || node_id.chars().any(char::is_control)
        {
            return Err(TelemetryError::InvalidResource(format!(
                "invalid node_override key '{node_id}'"
            )));
        }
        for (class, binding) in &ov.bindings {
            if !is_builtin_class(class) {
                return Err(TelemetryError::UnknownClass {
                    scope: format!("node:{node_id}"),
                    class: class.to_string(),
                });
            }
            if let BindingOverride::Override { policy_id } = binding {
                if !doc.policies.contains_key(policy_id) {
                    return Err(TelemetryError::UnknownPolicy(policy_id.to_string()));
                }
            }
        }
        for (from_id, to_id) in &ov.destination_overrides {
            if !doc.destinations.contains_key(from_id) {
                return Err(TelemetryError::UnknownDestination {
                    class: format!("node:{node_id}"),
                    destination: from_id.to_string(),
                });
            }
            if !doc.destinations.contains_key(to_id) {
                return Err(TelemetryError::UnknownDestination {
                    class: format!("node:{node_id}"),
                    destination: to_id.to_string(),
                });
            }
        }
    }

    Ok(())
}

/// Validate OTLP endpoint security (scheme, TLS, SSRF/metadata/link-local/unspecified,
/// embedded credentials, query/fragment, and self-loop detection).
pub fn validate_destination_security(
    id: &DestinationId,
    otlp: &OtlpDestinationSpec,
    self_canonical_endpoints: &BTreeSet<String>,
) -> Result<CanonicalEndpoint, TelemetryError> {
    let parsed = Url::parse(&otlp.endpoint).map_err(|_| TelemetryError::InvalidEndpoint {
        destination: id.to_string(),
        reason: "endpoint is not a valid URL".to_owned(),
    })?;
    let host_str = parsed
        .host_str()
        .ok_or_else(|| TelemetryError::InvalidEndpoint {
            destination: id.to_string(),
            reason: "endpoint URL missing host".to_owned(),
        })?;
    let trimmed = host_str.trim_start_matches('[').trim_end_matches(']');

    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        if is_forbidden_ip(ip) {
            return Err(TelemetryError::ForbiddenDestination {
                destination: id.to_string(),
                reason: format!("destination IP {ip} is forbidden (metadata, link-local, or unspecified address)"),
            });
        }
    } else if is_forbidden_hostname(trimmed) {
        return Err(TelemetryError::ForbiddenDestination {
            destination: id.to_string(),
            reason: format!("destination host '{trimmed}' is forbidden (metadata endpoint)"),
        });
    }

    let cfg = otlp.to_otlp_http_config(None);
    let canonical = cfg.validate(id)?;

    if self_canonical_endpoints.contains(&canonical.canonical_base) {
        return Err(TelemetryError::RouteLoopDetected {
            destination: id.to_string(),
            reason: format!(
                "destination '{}' loops back to this node's own OTLP receiver",
                canonical.sanitized_display
            ),
        });
    }

    Ok(canonical)
}

fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_unspecified()
                || v4.is_link_local() // covers 169.254.0.0/16 cloud metadata
                || v4.is_broadcast()
                || v4 == Ipv4Addr::new(169, 254, 169, 254)
        }
        IpAddr::V6(v6) => {
            let seg0 = v6.segments()[0];
            let is_link_local = (seg0 & 0xffc0) == 0xfe80;
            let is_ec2_metadata = v6 == Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254);
            v6.is_unspecified() || is_link_local || is_ec2_metadata
        }
    }
}

fn is_forbidden_hostname(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "metadata.google.internal"
            | "metadata"
            | "instance-data"
            | "metadata.azure.internal"
            | "169.254.169.254"
    )
}

fn canonicalize_endpoint_loose(raw: &str) -> Option<String> {
    let parsed = Url::parse(raw).ok()?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let host = parsed.host_str()?;
    let trimmed = host.trim_start_matches('[').trim_end_matches(']');
    let norm_host = if trimmed.eq_ignore_ascii_case("localhost") {
        "127.0.0.1".to_owned()
    } else if let Ok(ip) = trimmed.parse::<IpAddr>() {
        match ip {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => format!("[{v6}]"),
        }
    } else {
        trimmed.to_ascii_lowercase()
    };
    let port = parsed
        .port_or_known_default()
        .unwrap_or(if scheme == "https" { 443 } else { 80 });
    let path = parsed.path().trim_end_matches('/');
    if path.is_empty() || path == "/" {
        Some(format!("{scheme}://{norm_host}:{port}"))
    } else {
        Some(format!("{scheme}://{norm_host}:{port}{path}"))
    }
}

/// Result of a safe, bounded connectivity probe to an OTLP destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DestinationProbeResult {
    pub ok: bool,
    pub sanitized_endpoint: String,
    pub status_code: Option<u16>,
    pub latency_ms: u64,
    pub message: String,
}

/// Probe an OTLP destination safely without leaking secrets, following
/// redirects, or hitting forbidden metadata/SSRF targets.
pub async fn test_otlp_destination(
    id: &DestinationId,
    spec: &OtlpDestinationSpec,
    auth: Option<AuthMaterial>,
    self_endpoints: &[String],
    timeout: Duration,
) -> Result<DestinationProbeResult, TelemetryError> {
    let self_canonical: BTreeSet<String> = self_endpoints
        .iter()
        .filter_map(|raw| canonicalize_endpoint_loose(raw))
        .collect();
    let canonical = validate_destination_security(id, spec, &self_canonical)?;
    if let Some(a) = &auth {
        a.validate(id)?;
    }

    let target_signal = if spec.signals.metrics {
        Signal::Metrics
    } else if spec.signals.logs {
        Signal::Logs
    } else {
        Signal::Traces
    };
    let url = canonical.signal_url(target_signal);
    let sanitized = sanitize_endpoint(&url);

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(timeout.min(Duration::from_secs(5)))
        .build()
        .map_err(|err| TelemetryError::ProbeFailed(format!("http client init failed: {err}")))?;

    let started = std::time::Instant::now();
    // Send an empty valid protobuf body so real OTLP HTTP receivers answer 200/401/403/415
    // without polluting telemetry stores with fake data.
    let mut req = client
        .post(&url)
        .header(reqwest::header::CONTENT_TYPE, "application/x-protobuf")
        .body(Vec::<u8>::new());
    if let Some(a) = &auth {
        let (name, value) = a.to_header();
        req = req.header(name, value);
    }

    match req.send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let ok = resp.status().is_success();
            let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let message = if ok {
                "reachable and accepted empty OTLP probe".to_owned()
            } else {
                format!("endpoint responded with HTTP {status}")
            };
            Ok(DestinationProbeResult {
                ok,
                sanitized_endpoint: sanitized,
                status_code: Some(status),
                latency_ms,
                message,
            })
        }
        Err(err) => {
            let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let message = if err.is_timeout() {
                "probe timed out".to_owned()
            } else if err.is_connect() {
                "connection refused or unreachable".to_owned()
            } else {
                "TLS or transport error".to_owned()
            };
            Ok(DestinationProbeResult {
                ok: false,
                sanitized_endpoint: sanitized,
                status_code: None,
                latency_ms,
                message,
            })
        }
    }
}

/// Forward one durable OTLP HTTP/protobuf payload with `X-Nession-Telemetry-Hop: 1`
/// loop guard, hardened TLS/no-redirect client, and SSRF validation.
pub async fn forward_otlp_payload(
    id: &DestinationId,
    spec: &OtlpDestinationSpec,
    auth: Option<&AuthMaterial>,
    signal: Signal,
    payload: &[u8],
    self_endpoints: &[String],
    timeout: Duration,
) -> Result<(), TelemetryError> {
    let self_canonical: BTreeSet<String> = self_endpoints
        .iter()
        .filter_map(|raw| canonicalize_endpoint_loose(raw))
        .collect();
    let canonical = validate_destination_security(id, spec, &self_canonical)?;
    if let Some(a) = auth {
        a.validate(id)?;
    }
    let url = canonical.signal_url(signal);
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(timeout.min(Duration::from_secs(10)))
        .build()
        .map_err(|err| TelemetryError::TransportBuild(format!("http client init failed: {err}")))?;
    let mut req = client
        .post(&url)
        .header(reqwest::header::CONTENT_TYPE, "application/x-protobuf")
        .header(crate::ingest::TELEMETRY_HOP_HEADER, "1")
        .body(payload.to_vec());
    if let Some(a) = auth {
        let (name, value) = a.to_header();
        req = req.header(name, value);
    }
    let resp = req
        .send()
        .await
        .map_err(|err| TelemetryError::TransportBuild(format!("forward error: {err}")))?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(TelemetryError::TransportBuild(format!(
            "http_{}",
            resp.status().as_u16()
        )))
    }
}
