//! Shared Rust Telemetry SDK Foundation (`#5291`).
//!
//! Embeddable, process-owned OpenTelemetry substrate for Nession Rust crates.
//! Uses native `opentelemetry` / `opentelemetry_sdk` providers (`Meter`,
//! `Logger`, `Tracer`), static Class/Policy/Destination route compilation,
//! independent cumulative `ManualReader`s, bounded per-destination OTLP
//! HTTP/protobuf delivery, and lock-free self-diagnostics.
//!
//! No dependency on Nession business, runtime, MCP, Server, or Agent crates.

pub mod bootstrap;
pub mod config;
pub mod delivery;
pub mod diagnostics;
pub mod error;
pub mod identity;
pub mod provider;
pub mod readers;
pub mod routes;

// Re-export native OpenTelemetry primitives so callers use native handles
// directly without wrapper indirection.
pub use opentelemetry::logs::{AnyValue, LogRecord, Logger, Severity};
pub use opentelemetry::metrics::{Counter, Gauge, Histogram, Meter, UpDownCounter};
pub use opentelemetry::trace::{Span, SpanKind, Status, Tracer};
pub use opentelemetry::{InstrumentationScope, KeyValue};
pub use opentelemetry_sdk::logs::SdkLogger;
pub use opentelemetry_sdk::trace::SdkTracer;

pub use bootstrap::{
    TelemetryRedactedSummary, TelemetryRuntimeConfig, BOOTSTRAP_OTLP_DESTINATION_ID,
    ENV_TELEMETRY_ALLOW_INSECURE_LOOPBACK, ENV_TELEMETRY_AUTH_BEARER_TOKEN,
    ENV_TELEMETRY_AUTH_HEADER_NAME, ENV_TELEMETRY_AUTH_HEADER_VALUE,
    ENV_TELEMETRY_CARDINALITY_LIMIT, ENV_TELEMETRY_ENABLED, ENV_TELEMETRY_ENDPOINT,
    ENV_TELEMETRY_ENVIRONMENT, ENV_TELEMETRY_EXPORT_INTERVAL_MS, ENV_TELEMETRY_EXPORT_TIMEOUT_MS,
    ENV_TELEMETRY_LOCAL_SNAPSHOT, ENV_TELEMETRY_MAX_BATCH_BYTES, ENV_TELEMETRY_MAX_BATCH_COUNT,
    ENV_TELEMETRY_MAX_RETRIES, ENV_TELEMETRY_MAX_RETRY_AGE_MS, ENV_TELEMETRY_NODE_ID,
    ENV_TELEMETRY_QUEUE_CAPACITY, ENV_TELEMETRY_RETRY_INITIAL_BACKOFF_MS,
    ENV_TELEMETRY_RETRY_MAX_BACKOFF_MS, ENV_TELEMETRY_SHUTDOWN_DEADLINE_MS,
};
pub use config::{
    AuthMaterial, CanonicalEndpoint, ClassPolicy, DeliveryMode, DestinationConfig, DestinationId,
    DestinationKind, DestinationLimits, MetricTemporality, OtlpHttpConfig, SdkLimits, SecretString,
    TelemetryConfig,
};
pub use diagnostics::{
    contains_secret_like_material, sanitize_endpoint, DestinationStatus, FailureClass,
    LocalSnapshotStatus, ShutdownDisposition, SnapshotQuality, TelemetryStatus,
};
pub use error::TelemetryError;
pub use identity::{
    is_sensitive_key, looks_like_secret, validate_attribute, ClassSet, DeploymentEnvironment,
    InstrumentDecl, InstrumentKind, InstrumentUnit, ResourceConfig, ScopeSpec, ServiceRole, Signal,
    SignalSet, TelemetryClass, SCOPE_CLASSES_ATTRIBUTE, SERVICE_NAMESPACE,
};
pub use provider::{Telemetry, TelemetryBuilder};
pub use readers::{
    SnapshotHistogramPoint, SnapshotMetric, SnapshotMetricData, SnapshotScalarPoint,
    TelemetrySnapshot,
};
pub use routes::{
    class_set, CompiledDestination, CompiledDestinationKind, CompiledPlan, CompiledScope,
    DestinationRoutePreview, RoutePlanPreview, ScopeRoutePreview,
};
