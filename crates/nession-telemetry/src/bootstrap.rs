//! Shared process-level bootstrap configuration for `[telemetry]` across
//! `nession-server`, `nession-agent`, `nession-mcp`, and supported CLI
//! embedding entrypoints (`#4505`).
//!
//! One canonical schema, one validation owner, one environment-override owner,
//! and one redaction owner. Disabled by default: when `enabled = false`, zero
//! readers, zero background workers, and zero network egress are created.
//!
//! Ambient `OTEL_EXPORTER_OTLP_*` environment variables are NEVER read; only
//! explicit `NESSION_TELEMETRY_*` overrides are honored.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};

use crate::config::{
    AuthMaterial, ClassPolicy, DeliveryMode, DestinationConfig, DestinationId, DestinationKind,
    DestinationLimits, MetricTemporality, OtlpHttpConfig, SdkLimits, SecretString, TelemetryConfig,
};
use crate::diagnostics::sanitize_endpoint;
use crate::error::TelemetryError;
use crate::identity::{
    DeploymentEnvironment, ResourceConfig, ScopeSpec, ServiceRole, SignalSet, TelemetryClass,
};
use crate::provider::{Telemetry, TelemetryBuilder};
use crate::routes::CompiledPlan;

/// Canonical destination ID used by the `[telemetry]` OTLP HTTP bootstrap config.
pub const BOOTSTRAP_OTLP_DESTINATION_ID: &str = "otlp";

/// Explicit environment override names (never ambient `OTEL_*`).
pub const ENV_TELEMETRY_ENABLED: &str = "NESSION_TELEMETRY_ENABLED";
pub const ENV_TELEMETRY_ENDPOINT: &str = "NESSION_TELEMETRY_ENDPOINT";
pub const ENV_TELEMETRY_ALLOW_INSECURE_LOOPBACK: &str = "NESSION_TELEMETRY_ALLOW_INSECURE_LOOPBACK";
pub const ENV_TELEMETRY_AUTH_BEARER_TOKEN: &str = "NESSION_TELEMETRY_AUTH_BEARER_TOKEN";
pub const ENV_TELEMETRY_AUTH_HEADER_NAME: &str = "NESSION_TELEMETRY_AUTH_HEADER_NAME";
pub const ENV_TELEMETRY_AUTH_HEADER_VALUE: &str = "NESSION_TELEMETRY_AUTH_HEADER_VALUE";
pub const ENV_TELEMETRY_ENVIRONMENT: &str = "NESSION_TELEMETRY_ENVIRONMENT";
pub const ENV_TELEMETRY_NODE_ID: &str = "NESSION_TELEMETRY_NODE_ID";
pub const ENV_TELEMETRY_LOCAL_SNAPSHOT: &str = "NESSION_TELEMETRY_LOCAL_SNAPSHOT";
pub const ENV_TELEMETRY_EXPORT_INTERVAL_MS: &str = "NESSION_TELEMETRY_EXPORT_INTERVAL_MS";
pub const ENV_TELEMETRY_EXPORT_TIMEOUT_MS: &str = "NESSION_TELEMETRY_EXPORT_TIMEOUT_MS";
pub const ENV_TELEMETRY_QUEUE_CAPACITY: &str = "NESSION_TELEMETRY_QUEUE_CAPACITY";
pub const ENV_TELEMETRY_MAX_BATCH_COUNT: &str = "NESSION_TELEMETRY_MAX_BATCH_COUNT";
pub const ENV_TELEMETRY_MAX_BATCH_BYTES: &str = "NESSION_TELEMETRY_MAX_BATCH_BYTES";
pub const ENV_TELEMETRY_MAX_RETRIES: &str = "NESSION_TELEMETRY_MAX_RETRIES";
pub const ENV_TELEMETRY_RETRY_INITIAL_BACKOFF_MS: &str =
    "NESSION_TELEMETRY_RETRY_INITIAL_BACKOFF_MS";
pub const ENV_TELEMETRY_RETRY_MAX_BACKOFF_MS: &str = "NESSION_TELEMETRY_RETRY_MAX_BACKOFF_MS";
pub const ENV_TELEMETRY_MAX_RETRY_AGE_MS: &str = "NESSION_TELEMETRY_MAX_RETRY_AGE_MS";
pub const ENV_TELEMETRY_SHUTDOWN_DEADLINE_MS: &str = "NESSION_TELEMETRY_SHUTDOWN_DEADLINE_MS";
pub const ENV_TELEMETRY_CARDINALITY_LIMIT: &str = "NESSION_TELEMETRY_CARDINALITY_LIMIT";

const DEFAULT_EXPORT_INTERVAL_MS: u64 = 15_000;

fn default_true() -> bool {
    true
}

fn default_environment() -> DeploymentEnvironment {
    DeploymentEnvironment::Development
}

fn deserialize_secret_option<'de, D>(deserializer: D) -> Result<Option<SecretString>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(deserializer)?;
    Ok(opt.filter(|s| !s.is_empty()).map(SecretString::new))
}

/// Optional `[telemetry]` TOML section shared across Server, Agent, and
/// standalone MCP entrypoints.
///
/// Defaults to disabled (`enabled = false`). Auth fields are wrapped in
/// [`SecretString`] (redacted in `Debug` and skipped during `Serialize`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryRuntimeConfig {
    /// Master switch. Disabled by default: zero background tasks, zero readers,
    /// zero network connections.
    #[serde(default)]
    pub enabled: bool,
    /// Explicit OTLP HTTP base endpoint (e.g. `https://collector.example.com`
    /// or `http://127.0.0.1:4318` when `allow_insecure_loopback = true`).
    /// When `None` and `enabled = true`, only local in-memory snapshot collection
    /// runs (no network egress).
    #[serde(default)]
    pub endpoint: Option<String>,
    /// Explicit opt-in for plaintext `http://` on canonical loopback literals
    /// (`127.0.0.1`, `[::1]`, `localhost`) only.
    #[serde(default)]
    pub allow_insecure_loopback: bool,
    /// Optional Bearer token for OTLP HTTP export. Redacted in Debug, never serialized.
    #[serde(
        default,
        skip_serializing,
        deserialize_with = "deserialize_secret_option"
    )]
    pub auth_bearer_token: Option<SecretString>,
    /// Optional custom auth header name (paired with `auth_header_value`).
    #[serde(default)]
    pub auth_header_name: Option<String>,
    /// Optional custom auth header value. Redacted in Debug, never serialized.
    #[serde(
        default,
        skip_serializing,
        deserialize_with = "deserialize_secret_option"
    )]
    pub auth_header_value: Option<SecretString>,
    /// Deployment environment resource attribute (`development`, `staging`, `production`, `test`).
    #[serde(default = "default_environment")]
    pub environment: DeploymentEnvironment,
    /// Optional explicit stable node identity (`nession.node.id`).
    #[serde(default)]
    pub node_id: Option<String>,
    /// Enable local in-memory cumulative snapshot reader when telemetry is enabled.
    #[serde(default = "default_true")]
    pub local_snapshot: bool,
    /// Export interval in milliseconds (default 15_000 ms).
    #[serde(default)]
    pub export_interval_ms: Option<u64>,
    /// Per-request OTLP HTTP export timeout in milliseconds (default 5_000 ms).
    #[serde(default)]
    pub export_timeout_ms: Option<u64>,
    /// Per-destination bounded queue capacity (default 512).
    #[serde(default)]
    pub queue_capacity: Option<usize>,
    /// Per-destination max batch count (default 128).
    #[serde(default)]
    pub max_batch_count: Option<usize>,
    /// Per-destination max batch payload size in bytes (default 512 KiB).
    #[serde(default)]
    pub max_batch_bytes: Option<usize>,
    /// Maximum retry attempts on transient HTTP/network errors (default 3).
    #[serde(default)]
    pub max_retries: Option<u32>,
    /// Initial retry backoff in milliseconds (default 200 ms).
    #[serde(default)]
    pub retry_initial_backoff_ms: Option<u64>,
    /// Maximum retry backoff in milliseconds (default 2_000 ms).
    #[serde(default)]
    pub retry_max_backoff_ms: Option<u64>,
    /// Maximum wall-clock retry age in milliseconds (default 10_000 ms).
    #[serde(default)]
    pub max_retry_age_ms: Option<u64>,
    /// Bounded shutdown flush deadline in milliseconds (default 5_000 ms).
    #[serde(default)]
    pub shutdown_deadline_ms: Option<u64>,
    /// Per-instrument cardinality limit (default 2_000).
    #[serde(default)]
    pub cardinality_limit: Option<usize>,
}

impl Default for TelemetryRuntimeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            endpoint: None,
            allow_insecure_loopback: false,
            auth_bearer_token: None,
            auth_header_name: None,
            auth_header_value: None,
            environment: DeploymentEnvironment::Development,
            node_id: None,
            local_snapshot: true,
            export_interval_ms: None,
            export_timeout_ms: None,
            queue_capacity: None,
            max_batch_count: None,
            max_batch_bytes: None,
            max_retries: None,
            retry_initial_backoff_ms: None,
            retry_max_backoff_ms: None,
            max_retry_age_ms: None,
            shutdown_deadline_ms: None,
            cardinality_limit: None,
        }
    }
}

/// Redacted, JSON-serializable summary of `[telemetry]` suitable for
/// `--print-config`, startup logs, and diagnostics. Never contains credentials,
/// userinfo, or query parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TelemetryRedactedSummary {
    pub enabled: bool,
    pub endpoint: Option<String>,
    pub allow_insecure_loopback: bool,
    pub auth_configured: bool,
    pub environment: &'static str,
    pub local_snapshot: bool,
    pub export_interval_ms: u64,
    pub export_timeout_ms: u64,
    pub queue_capacity: usize,
    pub max_retries: u32,
    pub shutdown_deadline_ms: u64,
}

impl TelemetryRuntimeConfig {
    /// Apply explicit `NESSION_TELEMETRY_*` environment overrides.
    ///
    /// Invalid values fail closed before any side effects. Never reads ambient
    /// `OTEL_EXPORTER_OTLP_*` variables.
    pub fn apply_env_overrides(&mut self) -> Result<(), TelemetryError> {
        self.apply_env_overrides_with(|key| std::env::var(key).ok())
    }

    /// Apply explicit `NESSION_TELEMETRY_*` overrides from a custom lookup
    /// function (deterministic unit-test seam).
    pub fn apply_env_overrides_with<F>(&mut self, get: F) -> Result<(), TelemetryError>
    where
        F: Fn(&str) -> Option<String>,
    {
        if let Some(raw) = get(ENV_TELEMETRY_ENABLED).filter(|v| !v.is_empty()) {
            self.enabled = parse_bool_env(ENV_TELEMETRY_ENABLED, &raw)?;
        }
        if let Some(raw) = get(ENV_TELEMETRY_ENDPOINT) {
            let trimmed = raw.trim();
            self.endpoint = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            };
        }
        if let Some(raw) = get(ENV_TELEMETRY_ALLOW_INSECURE_LOOPBACK).filter(|v| !v.is_empty()) {
            self.allow_insecure_loopback =
                parse_bool_env(ENV_TELEMETRY_ALLOW_INSECURE_LOOPBACK, &raw)?;
        }
        if let Some(raw) = get(ENV_TELEMETRY_AUTH_BEARER_TOKEN) {
            self.auth_bearer_token = if raw.is_empty() {
                None
            } else {
                Some(SecretString::new(raw))
            };
        }
        if let Some(raw) = get(ENV_TELEMETRY_AUTH_HEADER_NAME) {
            self.auth_header_name = if raw.is_empty() { None } else { Some(raw) };
        }
        if let Some(raw) = get(ENV_TELEMETRY_AUTH_HEADER_VALUE) {
            self.auth_header_value = if raw.is_empty() {
                None
            } else {
                Some(SecretString::new(raw))
            };
        }
        if let Some(raw) = get(ENV_TELEMETRY_ENVIRONMENT).filter(|v| !v.is_empty()) {
            self.environment = match raw.trim().to_ascii_lowercase().as_str() {
                "development" | "dev" => DeploymentEnvironment::Development,
                "staging" => DeploymentEnvironment::Staging,
                "production" | "prod" => DeploymentEnvironment::Production,
                "test" => DeploymentEnvironment::Test,
                other => {
                    return Err(TelemetryError::InvalidLimit {
                        field: ENV_TELEMETRY_ENVIRONMENT,
                        reason: format!(
                            "must be one of development|staging|production|test; got {other:?}"
                        ),
                    });
                }
            };
        }
        if let Some(raw) = get(ENV_TELEMETRY_NODE_ID) {
            self.node_id = if raw.trim().is_empty() {
                None
            } else {
                Some(raw.trim().to_owned())
            };
        }
        if let Some(raw) = get(ENV_TELEMETRY_LOCAL_SNAPSHOT).filter(|v| !v.is_empty()) {
            self.local_snapshot = parse_bool_env(ENV_TELEMETRY_LOCAL_SNAPSHOT, &raw)?;
        }
        if let Some(raw) = get(ENV_TELEMETRY_EXPORT_INTERVAL_MS).filter(|v| !v.is_empty()) {
            self.export_interval_ms = Some(parse_u64_env(ENV_TELEMETRY_EXPORT_INTERVAL_MS, &raw)?);
        }
        if let Some(raw) = get(ENV_TELEMETRY_EXPORT_TIMEOUT_MS).filter(|v| !v.is_empty()) {
            self.export_timeout_ms = Some(parse_u64_env(ENV_TELEMETRY_EXPORT_TIMEOUT_MS, &raw)?);
        }
        if let Some(raw) = get(ENV_TELEMETRY_QUEUE_CAPACITY).filter(|v| !v.is_empty()) {
            self.queue_capacity = Some(parse_usize_env(ENV_TELEMETRY_QUEUE_CAPACITY, &raw)?);
        }
        if let Some(raw) = get(ENV_TELEMETRY_MAX_BATCH_COUNT).filter(|v| !v.is_empty()) {
            self.max_batch_count = Some(parse_usize_env(ENV_TELEMETRY_MAX_BATCH_COUNT, &raw)?);
        }
        if let Some(raw) = get(ENV_TELEMETRY_MAX_BATCH_BYTES).filter(|v| !v.is_empty()) {
            self.max_batch_bytes = Some(parse_usize_env(ENV_TELEMETRY_MAX_BATCH_BYTES, &raw)?);
        }
        if let Some(raw) = get(ENV_TELEMETRY_MAX_RETRIES).filter(|v| !v.is_empty()) {
            self.max_retries = Some(parse_u32_env(ENV_TELEMETRY_MAX_RETRIES, &raw)?);
        }
        if let Some(raw) = get(ENV_TELEMETRY_RETRY_INITIAL_BACKOFF_MS).filter(|v| !v.is_empty()) {
            self.retry_initial_backoff_ms =
                Some(parse_u64_env(ENV_TELEMETRY_RETRY_INITIAL_BACKOFF_MS, &raw)?);
        }
        if let Some(raw) = get(ENV_TELEMETRY_RETRY_MAX_BACKOFF_MS).filter(|v| !v.is_empty()) {
            self.retry_max_backoff_ms =
                Some(parse_u64_env(ENV_TELEMETRY_RETRY_MAX_BACKOFF_MS, &raw)?);
        }
        if let Some(raw) = get(ENV_TELEMETRY_MAX_RETRY_AGE_MS).filter(|v| !v.is_empty()) {
            self.max_retry_age_ms = Some(parse_u64_env(ENV_TELEMETRY_MAX_RETRY_AGE_MS, &raw)?);
        }
        if let Some(raw) = get(ENV_TELEMETRY_SHUTDOWN_DEADLINE_MS).filter(|v| !v.is_empty()) {
            self.shutdown_deadline_ms =
                Some(parse_u64_env(ENV_TELEMETRY_SHUTDOWN_DEADLINE_MS, &raw)?);
        }
        if let Some(raw) = get(ENV_TELEMETRY_CARDINALITY_LIMIT).filter(|v| !v.is_empty()) {
            self.cardinality_limit = Some(parse_usize_env(ENV_TELEMETRY_CARDINALITY_LIMIT, &raw)?);
        }
        Ok(())
    }

    /// Return the configured shutdown deadline (bounded by `SdkLimits`).
    pub fn shutdown_deadline(&self) -> Duration {
        Duration::from_millis(self.shutdown_deadline_ms.unwrap_or(5_000))
    }

    /// Build a redacted summary safe for `--print-config` and startup logs.
    pub fn redacted_summary(&self) -> TelemetryRedactedSummary {
        let dest_defaults = DestinationLimits::default();
        let sdk_defaults = SdkLimits::default();
        TelemetryRedactedSummary {
            enabled: self.enabled,
            endpoint: self.endpoint.as_deref().map(sanitize_endpoint),
            allow_insecure_loopback: self.allow_insecure_loopback,
            auth_configured: self.auth_bearer_token.is_some()
                || self.auth_header_name.is_some()
                || self.auth_header_value.is_some(),
            environment: self.environment.as_str(),
            local_snapshot: self.local_snapshot,
            export_interval_ms: self
                .export_interval_ms
                .unwrap_or(DEFAULT_EXPORT_INTERVAL_MS),
            export_timeout_ms: self.export_timeout_ms.unwrap_or_else(|| {
                u64::try_from(dest_defaults.export_timeout.as_millis()).unwrap_or(u64::MAX)
            }),
            queue_capacity: self.queue_capacity.unwrap_or(dest_defaults.queue_capacity),
            max_retries: self.max_retries.unwrap_or(dest_defaults.max_retries),
            shutdown_deadline_ms: self.shutdown_deadline_ms.unwrap_or_else(|| {
                u64::try_from(sdk_defaults.shutdown_deadline.as_millis()).unwrap_or(u64::MAX)
            }),
        }
    }

    /// Convert into the canonical [`TelemetryConfig`] validated by `nession-telemetry`.
    pub fn to_telemetry_config(&self) -> Result<TelemetryConfig, TelemetryError> {
        if !self.enabled {
            return Ok(TelemetryConfig::disabled());
        }

        let mut limits = SdkLimits::default();
        if let Some(deadline_ms) = self.shutdown_deadline_ms {
            limits.shutdown_deadline = Duration::from_millis(deadline_ms);
        }
        if let Some(cardinality) = self.cardinality_limit {
            limits.cardinality_limit = cardinality;
        }
        limits.validate()?;

        let mut dest_limits = DestinationLimits::default();
        if let Some(ms) = self.export_timeout_ms {
            dest_limits.export_timeout = Duration::from_millis(ms);
        }
        if let Some(cap) = self.queue_capacity {
            dest_limits.queue_capacity = cap;
        }
        if let Some(count) = self.max_batch_count {
            dest_limits.max_batch_count = count;
        }
        if let Some(bytes) = self.max_batch_bytes {
            dest_limits.max_batch_bytes = bytes;
        }
        if let Some(retries) = self.max_retries {
            dest_limits.max_retries = retries;
        }
        if let Some(ms) = self.retry_initial_backoff_ms {
            dest_limits.retry_initial_backoff = Duration::from_millis(ms);
        }
        if let Some(ms) = self.retry_max_backoff_ms {
            dest_limits.retry_max_backoff = Duration::from_millis(ms);
        }
        if let Some(ms) = self.max_retry_age_ms {
            dest_limits.max_retry_age = Duration::from_millis(ms);
        }

        let export_interval = Duration::from_millis(
            self.export_interval_ms
                .unwrap_or(DEFAULT_EXPORT_INTERVAL_MS),
        );

        let auth = self.resolve_auth()?;

        let mut destinations = BTreeMap::new();
        let mut policy_destinations = Vec::new();
        if let Some(endpoint) = self.endpoint.as_deref().filter(|s| !s.trim().is_empty()) {
            let dest_id = DestinationId::parse(BOOTSTRAP_OTLP_DESTINATION_ID)?;
            destinations.insert(
                dest_id.clone(),
                DestinationConfig {
                    id: dest_id.clone(),
                    kind: DestinationKind::OtlpHttp(OtlpHttpConfig {
                        endpoint: endpoint.trim().to_owned(),
                        allow_insecure_loopback: self.allow_insecure_loopback,
                        auth,
                        signals: SignalSet::ALL,
                        temporality: MetricTemporality::Cumulative,
                        limits: dest_limits,
                    }),
                },
            );
            policy_destinations.push(dest_id);
        } else if auth.is_some() {
            return Err(TelemetryError::InvalidAuthMaterial {
                destination: BOOTSTRAP_OTLP_DESTINATION_ID.to_owned(),
                reason: "telemetry auth material requires an explicit telemetry endpoint"
                    .to_owned(),
            });
        }

        let mut policies = BTreeMap::new();
        for (class, name) in [
            (TelemetryClass::runtime(), "runtime-default"),
            (TelemetryClass::business(), "business-default"),
        ] {
            policies.insert(
                class,
                ClassPolicy {
                    name: name.to_owned(),
                    enabled: true,
                    local_snapshot: self.local_snapshot,
                    interval: export_interval,
                    delivery: DeliveryMode::BestEffort,
                    temporality: MetricTemporality::Cumulative,
                    signals: SignalSet::ALL,
                    destinations: policy_destinations.clone(),
                },
            );
        }

        Ok(TelemetryConfig {
            enabled: true,
            limits,
            destinations,
            policies,
        })
    }

    fn resolve_auth(&self) -> Result<Option<AuthMaterial>, TelemetryError> {
        let has_bearer = self.auth_bearer_token.is_some();
        let has_header = self.auth_header_name.is_some() || self.auth_header_value.is_some();
        if has_bearer && has_header {
            return Err(TelemetryError::InvalidAuthMaterial {
                destination: BOOTSTRAP_OTLP_DESTINATION_ID.to_owned(),
                reason: "cannot configure both auth_bearer_token and auth_header_name/value"
                    .to_owned(),
            });
        }
        if let Some(token) = &self.auth_bearer_token {
            return Ok(Some(AuthMaterial::BearerToken(token.clone())));
        }
        match (&self.auth_header_name, &self.auth_header_value) {
            (Some(name), Some(value)) => Ok(Some(AuthMaterial::Header {
                name: name.clone(),
                value: value.clone(),
            })),
            (Some(_), None) | (None, Some(_)) => Err(TelemetryError::InvalidAuthMaterial {
                destination: BOOTSTRAP_OTLP_DESTINATION_ID.to_owned(),
                reason: "auth_header_name and auth_header_value must both be set".to_owned(),
            }),
            (None, None) => Ok(None),
        }
    }

    /// Validate resource + route compilation without creating any providers or tasks.
    pub fn validate(
        &self,
        role: ServiceRole,
        service_version: &str,
        scopes: &[ScopeSpec],
    ) -> Result<(), TelemetryError> {
        let mut resource = ResourceConfig::new(role, service_version, self.environment);
        if let Some(node_id) = &self.node_id {
            resource = resource.with_node_id(node_id.clone());
        }
        resource.validate()?;
        let config = self.to_telemetry_config()?;
        let _plan = CompiledPlan::compile(&config, scopes)?;
        Ok(())
    }

    /// Build the single process-owned [`Telemetry`] handle for `role` and `scopes`.
    pub fn build(
        &self,
        role: ServiceRole,
        service_version: &str,
        default_node_id: Option<String>,
        scopes: Vec<ScopeSpec>,
    ) -> Result<Telemetry, TelemetryError> {
        let mut resource = ResourceConfig::new(role, service_version, self.environment);
        if let Some(node_id) = self.node_id.clone().or(default_node_id) {
            resource = resource.with_node_id(node_id);
        }
        let config = self.to_telemetry_config()?;
        TelemetryBuilder::new(resource, config)
            .with_scopes(scopes)
            .build()
    }
}

fn parse_bool_env(name: &'static str, raw: &str) -> Result<bool, TelemetryError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        other => Err(TelemetryError::InvalidLimit {
            field: name,
            reason: format!("must be a boolean (true/false/1/0); got {other:?}"),
        }),
    }
}

fn parse_u64_env(name: &'static str, raw: &str) -> Result<u64, TelemetryError> {
    raw.trim()
        .parse::<u64>()
        .map_err(|_| TelemetryError::InvalidLimit {
            field: name,
            reason: format!("must be a non-negative integer; got {raw:?}"),
        })
}

fn parse_u32_env(name: &'static str, raw: &str) -> Result<u32, TelemetryError> {
    raw.trim()
        .parse::<u32>()
        .map_err(|_| TelemetryError::InvalidLimit {
            field: name,
            reason: format!("must be a non-negative integer; got {raw:?}"),
        })
}

fn parse_usize_env(name: &'static str, raw: &str) -> Result<usize, TelemetryError> {
    raw.trim()
        .parse::<usize>()
        .map_err(|_| TelemetryError::InvalidLimit {
            field: name,
            reason: format!("must be a non-negative integer; got {raw:?}"),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::ClassSet;

    fn test_scope() -> ScopeSpec {
        ScopeSpec::new(
            "nession.ws.runtime",
            "0.1.0",
            ClassSet::single(TelemetryClass::runtime()),
            SignalSet::ALL,
        )
    }

    #[test]
    fn default_config_is_disabled_and_validates_cleanly() {
        let cfg = TelemetryRuntimeConfig::default();
        assert!(!cfg.enabled);
        assert!(cfg
            .validate(ServiceRole::Server, "0.1.0", &[test_scope()])
            .is_ok());
        let summary = cfg.redacted_summary();
        assert!(!summary.enabled);
        assert!(!summary.auth_configured);
        assert!(summary.endpoint.is_none());
    }

    #[test]
    fn auth_secret_is_redacted_in_debug_and_excluded_from_json() {
        let cfg = TelemetryRuntimeConfig {
            enabled: true,
            endpoint: Some("https://user:pass@collector.example.com:4318?token=leak".to_owned()),
            auth_bearer_token: Some(SecretString::new("super-secret-bearer-token-12345")),
            ..Default::default()
        };
        let debug = format!("{cfg:?}");
        assert!(!debug.contains("super-secret-bearer-token-12345"));
        assert!(debug.contains("[REDACTED]"));

        let serialized = serde_json::to_string(&cfg).expect("serialize config");
        assert!(!serialized.contains("super-secret-bearer-token-12345"));

        let summary = serde_json::to_string(&cfg.redacted_summary()).expect("serialize summary");
        assert!(!summary.contains("super-secret-bearer-token-12345"));
        assert!(!summary.contains("user:pass"));
        assert!(!summary.contains("token=leak"));
        assert!(summary.contains("https://collector.example.com:4318"));
    }

    #[test]
    fn env_overrides_ignore_ambient_otel_and_validate_inputs() {
        let mut cfg = TelemetryRuntimeConfig::default();
        cfg.apply_env_overrides_with(|key| match key {
            ENV_TELEMETRY_ENABLED => Some("true".to_owned()),
            ENV_TELEMETRY_ENDPOINT => Some("http://127.0.0.1:4318".to_owned()),
            ENV_TELEMETRY_ALLOW_INSECURE_LOOPBACK => Some("true".to_owned()),
            ENV_TELEMETRY_QUEUE_CAPACITY => Some("64".to_owned()),
            ENV_TELEMETRY_MAX_RETRIES => Some("1".to_owned()),
            ENV_TELEMETRY_SHUTDOWN_DEADLINE_MS => Some("500".to_owned()),
            "OTEL_EXPORTER_OTLP_ENDPOINT" => {
                Some("https://should-never-be-read.invalid".to_owned())
            }
            _ => None,
        })
        .expect("valid env overrides");

        assert!(cfg.enabled);
        assert_eq!(cfg.endpoint.as_deref(), Some("http://127.0.0.1:4318"));
        assert!(cfg.allow_insecure_loopback);
        assert_eq!(cfg.queue_capacity, Some(64));
        assert_eq!(cfg.max_retries, Some(1));
        assert_eq!(cfg.shutdown_deadline_ms, Some(500));
        cfg.validate(ServiceRole::Agent, "0.1.0", &[test_scope()])
            .expect("compiled plan valid");
    }

    #[test]
    fn reject_insecure_non_loopback_and_conflicting_auth() {
        let cfg = TelemetryRuntimeConfig {
            enabled: true,
            endpoint: Some("http://collector.example.com:4318".to_owned()),
            allow_insecure_loopback: true,
            ..Default::default()
        };
        assert!(cfg
            .validate(ServiceRole::Server, "0.1.0", &[test_scope()])
            .is_err());

        let conflicting = TelemetryRuntimeConfig {
            enabled: true,
            endpoint: Some("https://collector.example.com:4318".to_owned()),
            auth_bearer_token: Some(SecretString::new("tok")),
            auth_header_name: Some("x-api-key".to_owned()),
            auth_header_value: Some(SecretString::new("val")),
            ..Default::default()
        };
        assert!(conflicting
            .validate(ServiceRole::Server, "0.1.0", &[test_scope()])
            .is_err());
    }
}
