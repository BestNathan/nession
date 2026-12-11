//! Immutable bootstrap configuration, secret-safe auth material, endpoint
//! security validation, and explicit startup limits.

use std::collections::BTreeMap;
use std::fmt;
use std::net::IpAddr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::diagnostics::sanitize_endpoint;
use crate::error::TelemetryError;
use crate::identity::{is_valid_dotted_ident, Signal, SignalSet, TelemetryClass};

/// Secret-safe runtime string wrapper.
///
/// `Debug` and `Display` always emit `[REDACTED]`. Not `Serialize`, so it
/// cannot accidentally leak into route previews or diagnostics JSON.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub(crate) fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Secret-safe authentication material for an OTLP HTTP destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthMaterial {
    BearerToken(SecretString),
    Header { name: String, value: SecretString },
}

impl AuthMaterial {
    pub fn validate(&self, destination: &DestinationId) -> Result<(), TelemetryError> {
        match self {
            Self::BearerToken(token) => {
                if token.is_empty() || token.expose().chars().any(char::is_control) {
                    return Err(TelemetryError::InvalidAuthMaterial {
                        destination: destination.to_string(),
                        reason: "bearer token must be non-empty and free of control chars"
                            .to_owned(),
                    });
                }
            }
            Self::Header { name, value } => {
                if name.is_empty()
                    || name.len() > 128
                    || !name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                {
                    return Err(TelemetryError::InvalidAuthMaterial {
                        destination: destination.to_string(),
                        reason: "auth header name contains invalid characters".to_owned(),
                    });
                }
                if value.is_empty() || value.expose().chars().any(char::is_control) {
                    return Err(TelemetryError::InvalidAuthMaterial {
                        destination: destination.to_string(),
                        reason: "auth header value must be non-empty and free of control chars"
                            .to_owned(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Return the header `(name, value)` to attach to outbound OTLP requests.
    pub(crate) fn to_header(&self) -> (&str, String) {
        match self {
            Self::BearerToken(token) => ("authorization", format!("Bearer {}", token.expose())),
            Self::Header { name, value } => (name.as_str(), value.expose().to_owned()),
        }
    }
}

/// Validated reusable destination identifier.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct DestinationId(String);

impl DestinationId {
    pub fn parse(raw: impl Into<String>) -> Result<Self, TelemetryError> {
        let s = raw.into();
        if s.len() > 64 || !is_valid_dotted_ident(&s) {
            return Err(TelemetryError::InvalidDestination {
                id: s,
                reason: "destination id must match [a-z][a-z0-9._-]{0,63}".to_owned(),
            });
        }
        Ok(Self(s))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DestinationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Delivery guarantee requested by a policy.
///
/// SDK V1 supports only `BestEffort`. `Durable` is rejected explicitly at
/// compile time and never silently downgraded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryMode {
    #[default]
    BestEffort,
    Durable,
}

impl DeliveryMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BestEffort => "best_effort",
            Self::Durable => "durable",
        }
    }
}

/// Metric aggregation temporality.
///
/// SDK V1 uses `Cumulative` readers; `Delta` is rejected explicitly when
/// incompatible rather than silently downgraded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricTemporality {
    #[default]
    Cumulative,
    Delta,
}

impl MetricTemporality {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cumulative => "cumulative",
            Self::Delta => "delta",
        }
    }
}

/// Validated, canonicalized OTLP HTTP endpoint.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CanonicalEndpoint {
    pub canonical_base: String,
    pub sanitized_display: String,
    pub is_loopback: bool,
}

impl CanonicalEndpoint {
    /// Build the concrete OTLP HTTP endpoint for a signal (`/v1/metrics`, `/v1/logs`, `/v1/traces`).
    pub fn signal_url(&self, signal: Signal) -> String {
        let suffix = signal.otlp_http_path();
        if self.canonical_base.ends_with(suffix) {
            self.canonical_base.clone()
        } else {
            format!("{}{suffix}", self.canonical_base.trim_end_matches('/'))
        }
    }
}

/// Explicit per-destination bounded delivery limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DestinationLimits {
    pub export_timeout: Duration,
    pub queue_capacity: usize,
    pub max_batch_count: usize,
    pub max_batch_bytes: usize,
    pub max_retries: u32,
    pub retry_initial_backoff: Duration,
    pub retry_max_backoff: Duration,
    pub max_retry_age: Duration,
}

impl Default for DestinationLimits {
    fn default() -> Self {
        Self {
            export_timeout: Duration::from_secs(5),
            queue_capacity: 512,
            max_batch_count: 128,
            max_batch_bytes: 512 * 1024,
            max_retries: 3,
            retry_initial_backoff: Duration::from_millis(200),
            retry_max_backoff: Duration::from_secs(2),
            max_retry_age: Duration::from_secs(10),
        }
    }
}

impl DestinationLimits {
    pub fn validate(&self, destination: &DestinationId) -> Result<(), TelemetryError> {
        if self.export_timeout < Duration::from_millis(20)
            || self.export_timeout > Duration::from_secs(60)
        {
            return Err(TelemetryError::InvalidDestination {
                id: destination.to_string(),
                reason: "export_timeout must be within 20ms..=60s".to_owned(),
            });
        }
        if self.queue_capacity == 0 || self.queue_capacity > 16_384 {
            return Err(TelemetryError::InvalidDestination {
                id: destination.to_string(),
                reason: "queue_capacity must be within 1..=16384".to_owned(),
            });
        }
        if self.max_batch_count == 0 || self.max_batch_count > 4_096 {
            return Err(TelemetryError::InvalidDestination {
                id: destination.to_string(),
                reason: "max_batch_count must be within 1..=4096".to_owned(),
            });
        }
        if self.max_batch_bytes < 256 || self.max_batch_bytes > 8 * 1024 * 1024 {
            return Err(TelemetryError::InvalidDestination {
                id: destination.to_string(),
                reason: "max_batch_bytes must be within 256B..=8MiB".to_owned(),
            });
        }
        if self.max_retries > 10 {
            return Err(TelemetryError::InvalidDestination {
                id: destination.to_string(),
                reason: "max_retries must be <= 10".to_owned(),
            });
        }
        if self.retry_initial_backoff > self.retry_max_backoff {
            return Err(TelemetryError::InvalidDestination {
                id: destination.to_string(),
                reason: "retry_initial_backoff cannot exceed retry_max_backoff".to_owned(),
            });
        }
        if self.max_retry_age > Duration::from_secs(120) {
            return Err(TelemetryError::InvalidDestination {
                id: destination.to_string(),
                reason: "max_retry_age must be <= 120s".to_owned(),
            });
        }
        Ok(())
    }
}

/// Configuration for an OTLP HTTP/protobuf destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtlpHttpConfig {
    pub endpoint: String,
    /// Plaintext `http://` is rejected unless explicitly enabled AND the host
    /// resolves to a loopback literal (`127.0.0.1`, `[::1]`, or `localhost`).
    pub allow_insecure_loopback: bool,
    pub auth: Option<AuthMaterial>,
    pub signals: SignalSet,
    pub temporality: MetricTemporality,
    pub limits: DestinationLimits,
}

impl OtlpHttpConfig {
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            allow_insecure_loopback: false,
            auth: None,
            signals: SignalSet::ALL,
            temporality: MetricTemporality::Cumulative,
            limits: DestinationLimits::default(),
        }
    }

    pub fn with_allow_insecure_loopback(mut self, allow: bool) -> Self {
        self.allow_insecure_loopback = allow;
        self
    }

    pub fn with_auth(mut self, auth: AuthMaterial) -> Self {
        self.auth = Some(auth);
        self
    }

    pub fn with_signals(mut self, signals: SignalSet) -> Self {
        self.signals = signals;
        self
    }

    pub fn with_temporality(mut self, temporality: MetricTemporality) -> Self {
        self.temporality = temporality;
        self
    }

    pub fn with_limits(mut self, limits: DestinationLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Validate security constraints and canonicalize the endpoint URL.
    pub fn validate(&self, id: &DestinationId) -> Result<CanonicalEndpoint, TelemetryError> {
        if self.signals.is_empty() {
            return Err(TelemetryError::InvalidDestination {
                id: id.to_string(),
                reason: "OTLP destination must declare at least one supported signal".to_owned(),
            });
        }
        if self.temporality != MetricTemporality::Cumulative {
            return Err(TelemetryError::IncompatibleRouteMerge {
                destination: id.to_string(),
                reason: format!(
                    "temporality '{}' is not supported by cumulative SDK V1 readers",
                    self.temporality.as_str()
                ),
            });
        }
        self.limits.validate(id)?;
        if let Some(auth) = &self.auth {
            auth.validate(id)?;
        }

        let parsed = Url::parse(&self.endpoint).map_err(|_| TelemetryError::InvalidEndpoint {
            destination: id.to_string(),
            reason: "endpoint is not a valid URL".to_owned(),
        })?;

        let scheme = parsed.scheme();
        if scheme != "https" && scheme != "http" {
            return Err(TelemetryError::InvalidEndpoint {
                destination: id.to_string(),
                reason: format!("unsupported scheme '{scheme}'; only https (or explicit loopback http) is allowed"),
            });
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(TelemetryError::InvalidEndpoint {
                destination: id.to_string(),
                reason: "endpoint URL must not contain embedded userinfo/credentials".to_owned(),
            });
        }
        if parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(TelemetryError::InvalidEndpoint {
                destination: id.to_string(),
                reason: "endpoint URL must not contain query parameters or fragments".to_owned(),
            });
        }
        let Some(host_str) = parsed.host_str() else {
            return Err(TelemetryError::InvalidEndpoint {
                destination: id.to_string(),
                reason: "endpoint URL is missing a host".to_owned(),
            });
        };
        let is_loopback = is_loopback_host(host_str);
        if scheme == "http" && !(self.allow_insecure_loopback && is_loopback) {
            return Err(TelemetryError::InvalidEndpoint {
                destination: id.to_string(),
                reason: "plaintext http is forbidden except for explicit loopback test/local configuration".to_owned(),
            });
        }

        let normalized_host = normalize_host_for_alias(host_str);
        let effective_port = parsed
            .port_or_known_default()
            .unwrap_or(if scheme == "https" { 443 } else { 80 });
        let normalized_path = parsed.path().trim_end_matches('/');
        let canonical_base = if normalized_path.is_empty() || normalized_path == "/" {
            format!("{scheme}://{normalized_host}:{effective_port}")
        } else {
            format!("{scheme}://{normalized_host}:{effective_port}{normalized_path}")
        };
        let sanitized_display = sanitize_endpoint(&self.endpoint);

        Ok(CanonicalEndpoint {
            canonical_base,
            sanitized_display,
            is_loopback,
        })
    }
}

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    trimmed.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn normalize_host_for_alias(host: &str) -> String {
    let trimmed = host.trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return "127.0.0.1".to_owned();
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => format!("[{v6}]"),
        };
    }
    trimmed.to_ascii_lowercase()
}

/// Typed destination implementation kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DestinationKind {
    /// Local bounded in-memory sink (no network I/O).
    Memory { max_entries: usize },
    /// Standard OTLP HTTP/protobuf destination.
    OtlpHttp(OtlpHttpConfig),
}

/// Named destination configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationConfig {
    pub id: DestinationId,
    pub kind: DestinationKind,
}

impl DestinationConfig {
    pub fn memory(id: DestinationId, max_entries: usize) -> Self {
        Self {
            id,
            kind: DestinationKind::Memory { max_entries },
        }
    }

    pub fn otlp_http(id: DestinationId, config: OtlpHttpConfig) -> Self {
        Self {
            id,
            kind: DestinationKind::OtlpHttp(config),
        }
    }
}

/// Effective policy bound to one [`TelemetryClass`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassPolicy {
    pub name: String,
    pub enabled: bool,
    pub local_snapshot: bool,
    pub interval: Duration,
    pub delivery: DeliveryMode,
    pub temporality: MetricTemporality,
    pub signals: SignalSet,
    pub destinations: Vec<DestinationId>,
}

impl ClassPolicy {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            enabled: true,
            local_snapshot: false,
            interval: Duration::from_secs(30),
            delivery: DeliveryMode::BestEffort,
            temporality: MetricTemporality::Cumulative,
            signals: SignalSet::ALL,
            destinations: Vec::new(),
        }
    }

    pub fn disabled(name: impl Into<String>) -> Self {
        Self {
            enabled: false,
            ..Self::new(name)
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
}

/// Global process-level SDK bounds enforced at bootstrap and collection time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SdkLimits {
    pub cardinality_limit: usize,
    pub max_scopes: usize,
    pub max_streams: usize,
    pub max_routes: usize,
    pub max_destinations: usize,
    pub shutdown_deadline: Duration,
    pub snapshot_min_interval: Duration,
}

impl Default for SdkLimits {
    fn default() -> Self {
        Self {
            cardinality_limit: 2_000,
            max_scopes: 64,
            max_streams: 512,
            max_routes: 64,
            max_destinations: 16,
            shutdown_deadline: Duration::from_secs(5),
            snapshot_min_interval: Duration::from_millis(100),
        }
    }
}

impl SdkLimits {
    pub fn validate(&self) -> Result<(), TelemetryError> {
        if self.cardinality_limit < 2 || self.cardinality_limit > 10_000 {
            return Err(TelemetryError::InvalidLimit {
                field: "cardinality_limit",
                reason: "must be within 2..=10000".to_owned(),
            });
        }
        if self.max_scopes == 0 || self.max_scopes > 512 {
            return Err(TelemetryError::InvalidLimit {
                field: "max_scopes",
                reason: "must be within 1..=512".to_owned(),
            });
        }
        if self.max_streams == 0 || self.max_streams > 4_096 {
            return Err(TelemetryError::InvalidLimit {
                field: "max_streams",
                reason: "must be within 1..=4096".to_owned(),
            });
        }
        if self.max_routes == 0 || self.max_routes > 512 {
            return Err(TelemetryError::InvalidLimit {
                field: "max_routes",
                reason: "must be within 1..=512".to_owned(),
            });
        }
        if self.max_destinations == 0 || self.max_destinations > 64 {
            return Err(TelemetryError::InvalidLimit {
                field: "max_destinations",
                reason: "must be within 1..=64".to_owned(),
            });
        }
        if self.shutdown_deadline < Duration::from_millis(50)
            || self.shutdown_deadline > Duration::from_secs(60)
        {
            return Err(TelemetryError::InvalidLimit {
                field: "shutdown_deadline",
                reason: "must be within 50ms..=60s".to_owned(),
            });
        }
        Ok(())
    }
}

/// Immutable bootstrap configuration for [`crate::Telemetry`].
///
/// Default is disabled (`enabled = false`, no external export, no backend
/// required).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryConfig {
    pub enabled: bool,
    pub policies: BTreeMap<TelemetryClass, ClassPolicy>,
    pub destinations: BTreeMap<DestinationId, DestinationConfig>,
    pub limits: SdkLimits,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        Self::disabled()
    }
}

impl TelemetryConfig {
    /// Disabled no-op configuration: no readers, no background tasks, no egress.
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            policies: BTreeMap::new(),
            destinations: BTreeMap::new(),
            limits: SdkLimits::default(),
        }
    }

    /// Local cumulative snapshot only (no external OTLP egress).
    pub fn local_snapshot_only() -> Self {
        let mut policies = BTreeMap::new();
        policies.insert(
            TelemetryClass::runtime(),
            ClassPolicy::new("local_runtime").with_local_snapshot(true),
        );
        policies.insert(
            TelemetryClass::business(),
            ClassPolicy::new("local_business").with_local_snapshot(true),
        );
        Self {
            enabled: true,
            policies,
            destinations: BTreeMap::new(),
            limits: SdkLimits::default(),
        }
    }

    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn with_policy(mut self, class: TelemetryClass, policy: ClassPolicy) -> Self {
        self.policies.insert(class, policy);
        self
    }

    pub fn with_destination(mut self, destination: DestinationConfig) -> Self {
        self.destinations
            .insert(destination.id.clone(), destination);
        self
    }

    pub fn with_limits(mut self, limits: SdkLimits) -> Self {
        self.limits = limits;
        self
    }
}
