//! Process resource identity, instrumentation scope metadata, telemetry classes,
//! and bounded attribute guards.

use std::collections::BTreeSet;
use std::fmt;

use opentelemetry::{InstrumentationScope, KeyValue};
use opentelemetry_sdk::Resource;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::TelemetryError;

/// Scope attribute key that carries the static, sorted, deduplicated class set
/// as scope routing metadata (never injected as a per-measurement metric label).
pub const SCOPE_CLASSES_ATTRIBUTE: &str = "nession.telemetry.classes";

/// Canonical `service.namespace` value for all Nession processes.
pub const SERVICE_NAMESPACE: &str = "nession";

const MAX_IDENT_LEN: usize = 128;
const MAX_VERSION_LEN: usize = 64;
const MAX_NODE_ID_LEN: usize = 128;
const MAX_ATTR_KEY_LEN: usize = 128;
const MAX_ATTR_VALUE_LEN: usize = 512;

/// Closed vocabulary for `service.name` (process runtime role).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceRole {
    Server,
    Agent,
    Mcp,
    Cli,
    Relay,
}

impl ServiceRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Server => "nession-server",
            Self::Agent => "nession-agent",
            Self::Mcp => "nession-mcp",
            Self::Cli => "nession-cli",
            Self::Relay => "nession-relay",
        }
    }
}

impl fmt::Display for ServiceRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Closed vocabulary for `deployment.environment.name`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentEnvironment {
    Development,
    Staging,
    Production,
    Test,
}

impl DeploymentEnvironment {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Development => "development",
            Self::Staging => "staging",
            Self::Production => "production",
            Self::Test => "test",
        }
    }
}

impl fmt::Display for DeploymentEnvironment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Process-level OpenTelemetry Resource identity.
///
/// Resource identity preserves distinct writers (`service.instance.id` per
/// process generation) and never flattens resource attributes into backend
/// metric labels or carries secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceConfig {
    pub service_namespace: String,
    pub service_name: ServiceRole,
    pub service_version: String,
    pub service_instance_id: String,
    pub deployment_environment: DeploymentEnvironment,
    pub node_id: Option<String>,
}

impl ResourceConfig {
    /// Construct a resource identity with a fresh per-generation `service.instance.id`.
    pub fn new(
        service_name: ServiceRole,
        service_version: impl Into<String>,
        deployment_environment: DeploymentEnvironment,
    ) -> Self {
        Self {
            service_namespace: SERVICE_NAMESPACE.to_owned(),
            service_name,
            service_version: service_version.into(),
            service_instance_id: Uuid::new_v4().to_string(),
            deployment_environment,
            node_id: None,
        }
    }

    pub fn with_instance_id(mut self, instance_id: impl Into<String>) -> Self {
        self.service_instance_id = instance_id.into();
        self
    }

    pub fn with_node_id(mut self, node_id: impl Into<String>) -> Self {
        self.node_id = Some(node_id.into());
        self
    }

    /// Validate all resource fields before creating any SDK provider.
    pub fn validate(&self) -> Result<(), TelemetryError> {
        if self.service_namespace != SERVICE_NAMESPACE {
            return Err(TelemetryError::InvalidResource(format!(
                "service.namespace must be '{SERVICE_NAMESPACE}'"
            )));
        }
        if self.service_version.is_empty()
            || self.service_version.len() > MAX_VERSION_LEN
            || self.service_version.chars().any(char::is_control)
        {
            return Err(TelemetryError::InvalidResource(
                "service.version must be non-empty printable ASCII/UTF-8 within 64 chars"
                    .to_owned(),
            ));
        }
        if looks_like_secret(&self.service_version) {
            return Err(TelemetryError::InvalidResource(
                "service.version contains secret-like material".to_owned(),
            ));
        }
        if self.service_instance_id.is_empty()
            || self.service_instance_id.len() > MAX_IDENT_LEN
            || self.service_instance_id.chars().any(char::is_control)
            || looks_like_secret(&self.service_instance_id)
        {
            return Err(TelemetryError::InvalidResource(
                "service.instance.id must be a safe non-empty identifier within 128 chars"
                    .to_owned(),
            ));
        }
        if let Some(node_id) = &self.node_id {
            if node_id.is_empty()
                || node_id.len() > MAX_NODE_ID_LEN
                || node_id.chars().any(char::is_control)
                || looks_like_secret(node_id)
            {
                return Err(TelemetryError::InvalidResource(
                    "node_id must be a safe non-empty identifier within 128 chars".to_owned(),
                ));
            }
        }
        Ok(())
    }

    /// Build the native OpenTelemetry `Resource`.
    pub fn to_otel_resource(&self) -> Resource {
        let mut attrs = vec![
            KeyValue::new("service.namespace", self.service_namespace.clone()),
            KeyValue::new("service.name", self.service_name.as_str().to_owned()),
            KeyValue::new("service.version", self.service_version.clone()),
            KeyValue::new("service.instance.id", self.service_instance_id.clone()),
            KeyValue::new(
                "deployment.environment.name",
                self.deployment_environment.as_str().to_owned(),
            ),
        ];
        if let Some(node_id) = &self.node_id {
            attrs.push(KeyValue::new("nession.node.id", node_id.clone()));
        }
        Resource::builder_empty().with_attributes(attrs).build()
    }
}

/// Validated telemetry class name used for static route compilation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TelemetryClass(String);

impl TelemetryClass {
    /// Default class for runtime/transport/infrastructure telemetry.
    pub const RUNTIME_STR: &'static str = "runtime";
    /// Default class for capability/product/business telemetry.
    pub const BUSINESS_STR: &'static str = "business";

    pub fn runtime() -> Self {
        Self(Self::RUNTIME_STR.to_owned())
    }

    pub fn business() -> Self {
        Self(Self::BUSINESS_STR.to_owned())
    }

    pub fn parse(raw: impl Into<String>) -> Result<Self, TelemetryError> {
        let s = raw.into();
        if !is_valid_class_name(&s) {
            return Err(TelemetryError::InvalidClass(format!(
                "class '{s}' must match [a-z][a-z0-9_-]{{0,31}}"
            )));
        }
        Ok(Self(s))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TelemetryClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Static, sorted, deduplicated, non-empty set of [`TelemetryClass`] memberships.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ClassSet(BTreeSet<TelemetryClass>);

impl ClassSet {
    pub fn new(classes: impl IntoIterator<Item = TelemetryClass>) -> Result<Self, TelemetryError> {
        let set: BTreeSet<TelemetryClass> = classes.into_iter().collect();
        if set.is_empty() {
            return Err(TelemetryError::InvalidClass(
                "ClassSet must contain at least one class".to_owned(),
            ));
        }
        Ok(Self(set))
    }

    pub fn single(class: TelemetryClass) -> Self {
        let mut set = BTreeSet::new();
        set.insert(class);
        Self(set)
    }

    pub fn iter(&self) -> impl Iterator<Item = &TelemetryClass> {
        self.0.iter()
    }

    pub fn contains(&self, class: &TelemetryClass) -> bool {
        self.0.contains(class)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Canonical deterministic CSV representation (`business,runtime`).
    pub fn canonical_csv(&self) -> String {
        let mut out = String::new();
        for (idx, class) in self.0.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push_str(class.as_str());
        }
        out
    }
}

/// OpenTelemetry signal kind supported by the SDK.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    Metrics,
    Logs,
    Traces,
}

impl Signal {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Metrics => "metrics",
            Self::Logs => "logs",
            Self::Traces => "traces",
        }
    }

    pub const fn otlp_http_path(self) -> &'static str {
        match self {
            Self::Metrics => "/v1/metrics",
            Self::Logs => "/v1/logs",
            Self::Traces => "/v1/traces",
        }
    }
}

impl fmt::Display for Signal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Compact bitset of OpenTelemetry signals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct SignalSet {
    pub metrics: bool,
    pub logs: bool,
    pub traces: bool,
}

impl SignalSet {
    pub const EMPTY: Self = Self {
        metrics: false,
        logs: false,
        traces: false,
    };
    pub const METRICS: Self = Self {
        metrics: true,
        logs: false,
        traces: false,
    };
    pub const LOGS: Self = Self {
        metrics: false,
        logs: true,
        traces: false,
    };
    pub const TRACES: Self = Self {
        metrics: false,
        logs: false,
        traces: true,
    };
    pub const ALL: Self = Self {
        metrics: true,
        logs: true,
        traces: true,
    };

    pub const fn is_empty(self) -> bool {
        !self.metrics && !self.logs && !self.traces
    }

    pub const fn contains(self, signal: Signal) -> bool {
        match signal {
            Signal::Metrics => self.metrics,
            Signal::Logs => self.logs,
            Signal::Traces => self.traces,
        }
    }

    pub const fn union(self, other: Self) -> Self {
        Self {
            metrics: self.metrics || other.metrics,
            logs: self.logs || other.logs,
            traces: self.traces || other.traces,
        }
    }

    pub const fn intersection(self, other: Self) -> Self {
        Self {
            metrics: self.metrics && other.metrics,
            logs: self.logs && other.logs,
            traces: self.traces && other.traces,
        }
    }

    pub fn signals(self) -> Vec<Signal> {
        let mut out = Vec::with_capacity(3);
        if self.metrics {
            out.push(Signal::Metrics);
        }
        if self.logs {
            out.push(Signal::Logs);
        }
        if self.traces {
            out.push(Signal::Traces);
        }
        out
    }
}

/// Bounded metric instrument kind for static conflict detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstrumentKind {
    Counter,
    UpDownCounter,
    Gauge,
    Histogram,
}

impl InstrumentKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Counter => "counter",
            Self::UpDownCounter => "up_down_counter",
            Self::Gauge => "gauge",
            Self::Histogram => "histogram",
        }
    }
}

/// Canonical UCUM-aligned instrument unit vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstrumentUnit {
    /// Dimensionless count (`"1"`).
    Count,
    /// Bytes (`"By"`).
    Byte,
    /// Nanoseconds (`"ns"`).
    Nanosecond,
    /// Milliseconds (`"ms"`).
    Millisecond,
    /// Seconds (`"s"`).
    Second,
    /// Dimensionless ratio (`"1"`).
    Ratio,
}

impl InstrumentUnit {
    pub const fn as_ucum(self) -> &'static str {
        match self {
            Self::Count => "1",
            Self::Byte => "By",
            Self::Nanosecond => "ns",
            Self::Millisecond => "ms",
            Self::Second => "s",
            Self::Ratio => "1",
        }
    }
}

/// Static instrument metadata declaration for construction-time conflict detection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstrumentDecl {
    pub name: String,
    pub kind: InstrumentKind,
    pub unit: InstrumentUnit,
    pub description: String,
}

impl InstrumentDecl {
    pub fn new(
        name: impl Into<String>,
        kind: InstrumentKind,
        unit: InstrumentUnit,
        description: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            kind,
            unit,
            description: description.into(),
        }
    }

    pub fn validate(&self, scope: &str) -> Result<(), TelemetryError> {
        if !is_valid_dotted_ident(&self.name) {
            return Err(TelemetryError::InvalidInstrument {
                scope: scope.to_owned(),
                instrument: self.name.clone(),
                reason: "name must match [a-z][a-z0-9._-]{0,127}".to_owned(),
            });
        }
        if self.description.len() > 256 || self.description.chars().any(char::is_control) {
            return Err(TelemetryError::InvalidInstrument {
                scope: scope.to_owned(),
                instrument: self.name.clone(),
                reason: "description must be printable and <= 256 chars".to_owned(),
            });
        }
        Ok(())
    }
}

/// Instrumentation scope identity + static [`ClassSet`] + declared signals/instruments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeSpec {
    pub name: String,
    pub version: String,
    pub classes: ClassSet,
    pub signals: SignalSet,
    pub instruments: Vec<InstrumentDecl>,
}

impl ScopeSpec {
    pub fn new(
        name: impl Into<String>,
        version: impl Into<String>,
        classes: ClassSet,
        signals: SignalSet,
    ) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            classes,
            signals,
            instruments: Vec::new(),
        }
    }

    pub fn with_instrument(mut self, decl: InstrumentDecl) -> Self {
        self.instruments.push(decl);
        self
    }

    pub fn with_instruments(mut self, decls: impl IntoIterator<Item = InstrumentDecl>) -> Self {
        self.instruments.extend(decls);
        self
    }

    pub fn validate(&self) -> Result<(), TelemetryError> {
        if !is_valid_dotted_ident(&self.name) {
            return Err(TelemetryError::InvalidScope(format!(
                "scope name '{}' must match [a-z][a-z0-9._-]{{0,127}}",
                self.name
            )));
        }
        if self.version.is_empty()
            || self.version.len() > MAX_VERSION_LEN
            || self.version.chars().any(char::is_control)
        {
            return Err(TelemetryError::InvalidScope(format!(
                "scope '{}' version must be non-empty and <= {MAX_VERSION_LEN} chars",
                self.name
            )));
        }
        if self.classes.is_empty() {
            return Err(TelemetryError::InvalidScope(format!(
                "scope '{}' must declare at least one telemetry class",
                self.name
            )));
        }
        if self.signals.is_empty() {
            return Err(TelemetryError::InvalidScope(format!(
                "scope '{}' must declare at least one signal",
                self.name
            )));
        }
        let mut seen = std::collections::BTreeMap::<&str, &InstrumentDecl>::new();
        for inst in &self.instruments {
            inst.validate(&self.name)?;
            if let Some(existing) = seen.insert(inst.name.as_str(), inst) {
                if existing.kind != inst.kind || existing.unit != inst.unit {
                    return Err(TelemetryError::ConflictingInstrument {
                        scope: self.name.clone(),
                        instrument: inst.name.clone(),
                        reason: format!(
                            "redeclared with kind={:?}/unit={:?} vs existing kind={:?}/unit={:?}",
                            inst.kind, inst.unit, existing.kind, existing.unit
                        ),
                    });
                }
            }
        }
        Ok(())
    }

    /// Build the native OpenTelemetry [`InstrumentationScope`] carrying the static
    /// `ClassSet` as scope routing metadata.
    pub fn to_instrumentation_scope(&self) -> InstrumentationScope {
        InstrumentationScope::builder(self.name.clone())
            .with_version(self.version.clone())
            .with_attributes([KeyValue::new(
                SCOPE_CLASSES_ATTRIBUTE,
                self.classes.canonical_csv(),
            )])
            .build()
    }
}

/// Check whether an attribute key is forbidden because it carries secrets,
/// credentials, or unbounded session/path/URL identifiers.
pub fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    const FORBIDDEN_SUBSTRINGS: &[&str] = &[
        "authorization",
        "secret",
        "password",
        "passwd",
        "token",
        "api_key",
        "apikey",
        "cookie",
        "credential",
        "private_key",
        "bearer",
        "access_key",
        "jwt",
    ];
    FORBIDDEN_SUBSTRINGS
        .iter()
        .any(|needle| lower.contains(needle))
}

/// Heuristic detector for secret-like values (tokens, bearer headers, embedded
/// URL credentials/query secrets).
pub fn looks_like_secret(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("bearer ") || lower.starts_with("basic ") {
        return true;
    }
    const SECRET_PREFIXES: &[&str] = &[
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
        "sk-",
        "xoxb-",
        "xoxp-",
        "akia",
        "-----begin ",
    ];
    if SECRET_PREFIXES.iter().any(|prefix| lower.contains(prefix)) {
        return true;
    }
    // Reject URLs carrying userinfo (`://user:pass@`) or secret query params.
    if let Some(scheme_pos) = lower.find("://") {
        let after_scheme = lower.get(scheme_pos + 3..).unwrap_or("");
        let authority_end = after_scheme.find('/').unwrap_or(after_scheme.len());
        let authority = after_scheme.get(..authority_end).unwrap_or("");
        if authority.contains('@') {
            return true;
        }
        if let Some(query_pos) = after_scheme.find('?') {
            let query = after_scheme.get(query_pos + 1..).unwrap_or("");
            if query.contains("token=")
                || query.contains("key=")
                || query.contains("secret=")
                || query.contains("password=")
                || query.contains("auth=")
            {
                return true;
            }
        }
    }
    false
}

/// Validate a bounded, non-sensitive attribute key/value pair.
pub fn validate_attribute(key: &str, value: &str) -> Result<(), TelemetryError> {
    if key.is_empty() || key.len() > MAX_ATTR_KEY_LEN || key.chars().any(char::is_control) {
        return Err(TelemetryError::SensitiveAttribute {
            key: key.to_owned(),
            reason: "attribute key must be non-empty printable text within 128 chars".to_owned(),
        });
    }
    if is_sensitive_key(key) {
        return Err(TelemetryError::SensitiveAttribute {
            key: key.to_owned(),
            reason: "attribute key matches forbidden secret/credential pattern".to_owned(),
        });
    }
    if value.len() > MAX_ATTR_VALUE_LEN || value.chars().any(char::is_control) {
        return Err(TelemetryError::SensitiveAttribute {
            key: key.to_owned(),
            reason: "attribute value exceeds length bound or contains control chars".to_owned(),
        });
    }
    if looks_like_secret(value) {
        return Err(TelemetryError::SensitiveAttribute {
            key: key.to_owned(),
            reason: "attribute value matches secret/credential material".to_owned(),
        });
    }
    Ok(())
}

pub(crate) fn is_valid_class_name(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !first.is_ascii_lowercase() {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

pub(crate) fn is_valid_dotted_ident(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_IDENT_LEN {
        return false;
    }
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !first.is_ascii_lowercase() {
        return false;
    }
    bytes.iter().all(|&b| {
        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'_' || b == b'-'
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::sanitize_endpoint;

    #[test]
    fn class_set_is_sorted_and_deduplicated() {
        let cs = match ClassSet::new([
            TelemetryClass::runtime(),
            TelemetryClass::business(),
            TelemetryClass::runtime(),
        ]) {
            Ok(c) => c,
            Err(err) => panic!("valid class set: {err}"),
        };
        assert_eq!(cs.len(), 2);
        assert_eq!(cs.canonical_csv(), "business,runtime");
    }

    #[test]
    fn resource_validation_rejects_bad_namespace_and_secrets() {
        let mut res =
            ResourceConfig::new(ServiceRole::Server, "1.4.6", DeploymentEnvironment::Test);
        assert!(res.validate().is_ok());

        res.service_namespace = "other".to_owned();
        assert!(res.validate().is_err());

        let bad_node =
            ResourceConfig::new(ServiceRole::Agent, "1.4.6", DeploymentEnvironment::Test)
                .with_node_id("ghp_leakedToken12345");
        assert!(bad_node.validate().is_err());
    }

    #[test]
    fn sanitize_endpoint_strips_userinfo_query_and_fragment() {
        assert_eq!(
            sanitize_endpoint("https://user:pass@collector.example.com:4318/otlp?token=abc#frag"),
            "https://collector.example.com:4318/otlp"
        );
        assert_eq!(
            sanitize_endpoint("http://127.0.0.1:4318/"),
            "http://127.0.0.1:4318"
        );
    }
}
