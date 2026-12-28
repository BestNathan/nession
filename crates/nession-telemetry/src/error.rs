//! Typed error contract for `nession-telemetry`.

use thiserror::Error;

/// Errors returned during telemetry configuration validation, route compilation,
/// scope lookup, or SDK bootstrap.
///
/// Bootstrap validates all inputs before starting readers or background tasks.
/// Error messages never echo raw credentials or URL query/userinfo strings.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum TelemetryError {
    #[error("invalid resource configuration: {0}")]
    InvalidResource(String),

    #[error("invalid scope specification: {0}")]
    InvalidScope(String),

    #[error("invalid telemetry class: {0}")]
    InvalidClass(String),

    #[error("scope '{scope}' references unknown telemetry class '{class}'")]
    UnknownClass { scope: String, class: String },

    #[error("invalid instrument '{instrument}' in scope '{scope}': {reason}")]
    InvalidInstrument {
        scope: String,
        instrument: String,
        reason: String,
    },

    #[error("conflicting scope identity for '{name}': {reason}")]
    ConflictingScopeIdentity { name: String, reason: String },

    #[error("conflicting instrument '{instrument}' in scope '{scope}': {reason}")]
    ConflictingInstrument {
        scope: String,
        instrument: String,
        reason: String,
    },

    #[error("invalid policy for class '{class}': {reason}")]
    InvalidPolicy { class: String, reason: String },

    #[error("invalid destination '{id}': {reason}")]
    InvalidDestination { id: String, reason: String },

    #[error("class '{class}' references unknown destination '{destination}'")]
    UnknownDestination { class: String, destination: String },

    #[error("unsupported delivery mode '{mode}' for class '{class}': durable delivery is not supported in SDK V1")]
    UnsupportedDeliveryMode { class: String, mode: String },

    #[error(
        "unsupported signal '{signal}' for scope '{scope}' targeting destination '{destination}'"
    )]
    UnsupportedSignal {
        scope: String,
        destination: String,
        signal: String,
    },

    #[error("incompatible route merge for destination '{destination}': {reason}")]
    IncompatibleRouteMerge { destination: String, reason: String },

    #[error("ambiguous endpoint alias for '{canonical_endpoint}': destinations '{first}' and '{second}' target the same sink ({reason})")]
    EndpointAliasConflict {
        canonical_endpoint: String,
        first: String,
        second: String,
        reason: String,
    },

    #[error("route loop detected for destination '{destination}': {reason}")]
    RouteLoopDetected { destination: String, reason: String },

    #[error("invalid endpoint for destination '{destination}': {reason}")]
    InvalidEndpoint { destination: String, reason: String },

    #[error("forbidden destination '{destination}': {reason}")]
    ForbiddenDestination { destination: String, reason: String },

    #[error("policy '{policy}' is still referenced and cannot be deleted: {references}")]
    PolicyInUse { policy: String, references: String },

    #[error("destination '{destination}' is still referenced and cannot be deleted: {references}")]
    DestinationInUse {
        destination: String,
        references: String,
    },

    #[error("unknown policy '{0}'")]
    UnknownPolicy(String),

    #[error("stale revision: expected > {current}, got {incoming}")]
    StaleRevision { current: u64, incoming: u64 },

    #[error("revision conflict: expected {expected}, current {current}")]
    RevisionConflict { expected: u64, current: u64 },

    #[error("storage error: {0}")]
    Storage(String),

    #[error("spool exhausted for destination '{destination}': {reason}")]
    SpoolExhausted { destination: String, reason: String },

    #[error("invalid ingest payload: {0}")]
    InvalidIngestPayload(String),

    #[error("unsupported signal '{0}'")]
    UnsupportedIngestSignal(String),

    #[error("unauthorized telemetry request: {0}")]
    Unauthorized(String),

    #[error("forbidden sender identity: {0}")]
    ForbiddenSender(String),

    #[error("unsupported provider schema for '{provider}' version '{schema_version}': {reason}")]
    UnsupportedProviderSchema {
        provider: String,
        schema_version: String,
        reason: String,
    },

    #[error("payload too large: actual {actual} > max {max}")]
    PayloadTooLarge { actual: usize, max: usize },

    #[error("destination probe failed: {0}")]
    ProbeFailed(String),

    #[error("invalid auth material for destination '{destination}': {reason}")]
    InvalidAuthMaterial { destination: String, reason: String },

    #[error("rejected sensitive attribute '{key}': {reason}")]
    SensitiveAttribute { key: String, reason: String },

    #[error("limit '{limit}' exceeded: actual {actual} > max {max}")]
    LimitExceeded {
        limit: &'static str,
        actual: usize,
        max: usize,
    },

    #[error("invalid limit '{field}': {reason}")]
    InvalidLimit { field: &'static str, reason: String },

    #[error("unknown instrumentation scope '{0}'")]
    UnknownScope(String),

    #[error("failed to construct OTLP transport: {0}")]
    TransportBuild(String),
}
