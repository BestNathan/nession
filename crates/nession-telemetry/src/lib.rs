//! Shared Rust Telemetry SDK Foundation (`#5291`).
//!
//! Embeddable, process-owned OpenTelemetry substrate for Nession Rust crates.
//! Uses native `opentelemetry` / `opentelemetry_sdk` providers (`Meter`,
//! `Logger`, `Tracer`), static Class/Policy/Destination route compilation,
//! independent cumulative `ManualReader`s, bounded per-destination OTLP
//! HTTP/protobuf delivery, and lock-free self-diagnostics.
//!
//! No dependency on Nession business, runtime, MCP, Server, or Agent crates.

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
