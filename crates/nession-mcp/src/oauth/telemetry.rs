//! Bounded OpenTelemetry observability for Embedded MCP OAuth (`#4505` SC-05).
//!
//! Emits bounded native OTel metrics and structured log events for:
//! - Authorization approve / deny / error (`nession.oauth.authorization.requests`)
//! - Token exchange & refresh rotation (`nession.oauth.token.requests`,
//!   `nession.oauth.token.duration`, `nession.oauth.refresh.replay`)
//! - MCP OAuth bearer token verification (`nession.oauth.mcp_verify.requests`)
//!
//! Strict privacy & cardinality invariants:
//! - Closed-enum attributes ONLY (`operation`, `grant_type`, `result`,
//!   `error_class`, `client_family`).
//! - NEVER emits `client_id`, redirect URIs, authorization codes, PKCE
//!   verifiers, `state`, cookies, passwords, root credentials, access/refresh
//!   tokens, raw `Authorization` headers, full URLs, or arbitrary error strings.
//! - Success is recorded ONLY AFTER the response is actually minted.
//! - Best-effort telemetry: a disabled or stalled collector never alters OAuth
//!   or MCP responses.

use std::sync::Arc;
use std::time::Duration;

use nession_telemetry::{
    AnyValue, ClassSet, Counter, Histogram, InstrumentDecl, InstrumentKind, InstrumentUnit,
    KeyValue, LogRecord as _, Logger as _, ScopeSpec, SdkLogger, Severity, SignalSet, Telemetry,
    TelemetryClass, TelemetryError,
};
use url::Url;

/// Canonical OpenTelemetry instrumentation scope name for MCP OAuth (`#4505`).
pub const OAUTH_SCOPE_NAME: &str = "nession.auth.oauth";

/// Canonical metric names.
pub const METRIC_OAUTH_AUTHORIZATION_REQUESTS: &str = "nession.oauth.authorization.requests";
pub const METRIC_OAUTH_TOKEN_REQUESTS: &str = "nession.oauth.token.requests";
pub const METRIC_OAUTH_TOKEN_DURATION: &str = "nession.oauth.token.duration";
pub const METRIC_OAUTH_REFRESH_REPLAY: &str = "nession.oauth.refresh.replay";
pub const METRIC_OAUTH_MCP_VERIFY_REQUESTS: &str = "nession.oauth.mcp_verify.requests";

/// Build the canonical [`ScopeSpec`] for `nession.auth.oauth` (`ClassSet = [business]`).
pub fn oauth_scope_spec() -> ScopeSpec {
    ScopeSpec::new(
        OAUTH_SCOPE_NAME,
        env!("CARGO_PKG_VERSION"),
        ClassSet::single(TelemetryClass::business()),
        SignalSet::METRICS.union(SignalSet::LOGS),
    )
    .with_instrument(InstrumentDecl::new(
        METRIC_OAUTH_AUTHORIZATION_REQUESTS,
        InstrumentKind::Counter,
        InstrumentUnit::Count,
        "OAuth authorization endpoint terminal outcomes",
    ))
    .with_instrument(InstrumentDecl::new(
        METRIC_OAUTH_TOKEN_REQUESTS,
        InstrumentKind::Counter,
        InstrumentUnit::Count,
        "OAuth token endpoint terminal outcomes by grant type",
    ))
    .with_instrument(InstrumentDecl::new(
        METRIC_OAUTH_TOKEN_DURATION,
        InstrumentKind::Histogram,
        InstrumentUnit::Second,
        "OAuth token endpoint request duration in seconds",
    ))
    .with_instrument(InstrumentDecl::new(
        METRIC_OAUTH_REFRESH_REPLAY,
        InstrumentKind::Counter,
        InstrumentUnit::Count,
        "OAuth refresh token replay detections",
    ))
    .with_instrument(InstrumentDecl::new(
        METRIC_OAUTH_MCP_VERIFY_REQUESTS,
        InstrumentKind::Counter,
        InstrumentUnit::Count,
        "MCP OAuth bearer token verification outcomes",
    ))
}

/// Bounded client family classification derived ONLY from validated known client IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthClientFamily {
    ChatGpt,
    Claude,
    Other,
    Unknown,
}

impl OAuthClientFamily {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ChatGpt => "chatgpt",
            Self::Claude => "claude",
            Self::Other => "other",
            Self::Unknown => "unknown",
        }
    }

    /// Classify a validated CIMD `client_id` URL into a closed family enum.
    /// Never retains or exposes the raw `client_id` URL.
    pub fn from_validated_client_id(client_id: &str) -> Self {
        let Ok(url) = Url::parse(client_id) else {
            return Self::Unknown;
        };
        let Some(host) = url.host_str() else {
            return Self::Unknown;
        };
        let host = host.to_ascii_lowercase();
        if host == "chatgpt.com"
            || host.ends_with(".chatgpt.com")
            || host == "openai.com"
            || host.ends_with(".openai.com")
        {
            Self::ChatGpt
        } else if host == "claude.ai"
            || host.ends_with(".claude.ai")
            || host == "anthropic.com"
            || host.ends_with(".anthropic.com")
        {
            Self::Claude
        } else {
            Self::Other
        }
    }
}

/// Bounded authorization operation kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthAuthorizeOperation {
    AuthorizeGet,
    AuthorizePost,
}

impl OAuthAuthorizeOperation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AuthorizeGet => "authorize_get",
            Self::AuthorizePost => "authorize_post",
        }
    }
}

/// Bounded authorization terminal result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthAuthorizeResult {
    Approved,
    Denied,
    Error,
}

impl OAuthAuthorizeResult {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::Denied => "denied",
            Self::Error => "error",
        }
    }
}

/// Bounded OAuth token grant type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthGrantType {
    AuthorizationCode,
    RefreshToken,
    Unsupported,
    Missing,
}

impl OAuthGrantType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AuthorizationCode => "authorization_code",
            Self::RefreshToken => "refresh_token",
            Self::Unsupported => "unsupported",
            Self::Missing => "missing",
        }
    }
}

/// Bounded OAuth token / verification outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthTokenResult {
    Success,
    Error,
}

impl OAuthTokenResult {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Error => "error",
        }
    }
}

/// Closed-enum error classification (never arbitrary error strings).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthErrorClass {
    None,
    RateLimited,
    InvalidRequest,
    InvalidClient,
    InvalidGrant,
    RefreshReplay,
    InvalidTarget,
    InvalidScope,
    UnsupportedGrantType,
    UnsupportedResponseType,
    CsrfRejected,
    OriginRejected,
    HostRejected,
    InvalidCredentials,
    ExpiredTransaction,
    CapacityExceeded,
    MissingBearer,
    InvalidToken,
    InsufficientScope,
    ServerError,
}

impl OAuthErrorClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::RateLimited => "rate_limited",
            Self::InvalidRequest => "invalid_request",
            Self::InvalidClient => "invalid_client",
            Self::InvalidGrant => "invalid_grant",
            Self::RefreshReplay => "refresh_replay",
            Self::InvalidTarget => "invalid_target",
            Self::InvalidScope => "invalid_scope",
            Self::UnsupportedGrantType => "unsupported_grant_type",
            Self::UnsupportedResponseType => "unsupported_response_type",
            Self::CsrfRejected => "csrf_rejected",
            Self::OriginRejected => "origin_rejected",
            Self::HostRejected => "host_rejected",
            Self::InvalidCredentials => "invalid_credentials",
            Self::ExpiredTransaction => "expired_transaction",
            Self::CapacityExceeded => "capacity_exceeded",
            Self::MissingBearer => "missing_bearer",
            Self::InvalidToken => "invalid_token",
            Self::InsufficientScope => "insufficient_scope",
            Self::ServerError => "server_error",
        }
    }
}

struct OAuthInstruments {
    authorization_requests: Counter<u64>,
    token_requests: Counter<u64>,
    token_duration: Histogram<f64>,
    refresh_replay: Counter<u64>,
    mcp_verify_requests: Counter<u64>,
    logger: SdkLogger,
}

/// Process-lifetime handle for MCP OAuth observability.
///
/// Cloneable and cheap. When telemetry is disabled, every record call is a no-op.
#[derive(Clone, Default)]
pub struct OAuthTelemetry {
    inner: Option<Arc<OAuthInstruments>>,
}

impl std::fmt::Debug for OAuthTelemetry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthTelemetry")
            .field("enabled", &self.inner.is_some())
            .finish()
    }
}

impl OAuthTelemetry {
    /// Disabled no-op telemetry handle.
    pub fn disabled() -> Self {
        Self { inner: None }
    }

    /// Construct from a process-owned [`Telemetry`] handle.
    ///
    /// Returns a no-op handle when `telemetry.is_enabled() == false`.
    pub fn from_telemetry(telemetry: &Telemetry) -> Result<Self, TelemetryError> {
        if !telemetry.is_enabled() {
            return Ok(Self::disabled());
        }
        let meter = telemetry.meter(OAUTH_SCOPE_NAME)?;
        let logger = telemetry.logger(OAUTH_SCOPE_NAME)?;
        Ok(Self {
            inner: Some(Arc::new(OAuthInstruments {
                authorization_requests: meter
                    .u64_counter(METRIC_OAUTH_AUTHORIZATION_REQUESTS)
                    .with_unit("1")
                    .with_description("OAuth authorization endpoint terminal outcomes")
                    .build(),
                token_requests: meter
                    .u64_counter(METRIC_OAUTH_TOKEN_REQUESTS)
                    .with_unit("1")
                    .with_description("OAuth token endpoint terminal outcomes by grant type")
                    .build(),
                token_duration: meter
                    .f64_histogram(METRIC_OAUTH_TOKEN_DURATION)
                    .with_unit("s")
                    .with_description("OAuth token endpoint request duration in seconds")
                    .build(),
                refresh_replay: meter
                    .u64_counter(METRIC_OAUTH_REFRESH_REPLAY)
                    .with_unit("1")
                    .with_description("OAuth refresh token replay detections")
                    .build(),
                mcp_verify_requests: meter
                    .u64_counter(METRIC_OAUTH_MCP_VERIFY_REQUESTS)
                    .with_unit("1")
                    .with_description("MCP OAuth bearer token verification outcomes")
                    .build(),
                logger,
            })),
        })
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.is_some()
    }

    /// Record one terminal outcome for an `/oauth/authorize` request.
    pub fn record_authorization(
        &self,
        operation: OAuthAuthorizeOperation,
        result: OAuthAuthorizeResult,
        error_class: OAuthErrorClass,
        client_family: OAuthClientFamily,
    ) {
        let Some(inst) = &self.inner else {
            return;
        };
        let attrs = [
            KeyValue::new("operation", operation.as_str()),
            KeyValue::new("result", result.as_str()),
            KeyValue::new("error_class", error_class.as_str()),
            KeyValue::new("client_family", client_family.as_str()),
        ];
        inst.authorization_requests.add(1, &attrs);

        let mut record = inst.logger.create_log_record();
        record.set_event_name("oauth.authorization.completed");
        let (sev_num, sev_text) = match result {
            OAuthAuthorizeResult::Approved | OAuthAuthorizeResult::Denied => {
                (Severity::Info, "INFO")
            }
            OAuthAuthorizeResult::Error => (Severity::Warn, "WARN"),
        };
        record.set_severity_number(sev_num);
        record.set_severity_text(sev_text);
        record.set_body(AnyValue::from("oauth authorization completed"));
        record.add_attribute("operation", operation.as_str());
        record.add_attribute("result", result.as_str());
        record.add_attribute("error_class", error_class.as_str());
        record.add_attribute("client_family", client_family.as_str());
        inst.logger.emit(record);
    }

    /// Record one terminal outcome for a `POST /oauth/token` request.
    ///
    /// Call ONLY AFTER the response has been minted/constructed.
    /// Replay detections also increment `nession.oauth.refresh.replay` once and
    /// emit the dedicated `oauth.token.refresh.replay_detected` structured event.
    pub fn record_token_outcome(
        &self,
        grant_type: OAuthGrantType,
        result: OAuthTokenResult,
        error_class: OAuthErrorClass,
        client_family: OAuthClientFamily,
        duration: Duration,
    ) {
        let Some(inst) = &self.inner else {
            return;
        };
        let attrs = [
            KeyValue::new("grant_type", grant_type.as_str()),
            KeyValue::new("result", result.as_str()),
            KeyValue::new("error_class", error_class.as_str()),
            KeyValue::new("client_family", client_family.as_str()),
        ];
        inst.token_requests.add(1, &attrs);
        inst.token_duration.record(
            duration.as_secs_f64(),
            &[
                KeyValue::new("grant_type", grant_type.as_str()),
                KeyValue::new("result", result.as_str()),
            ],
        );

        let is_replay = error_class == OAuthErrorClass::RefreshReplay;
        if is_replay {
            inst.refresh_replay
                .add(1, &[KeyValue::new("client_family", client_family.as_str())]);
        }

        let (event_name, body, sev_num, sev_text) = match (grant_type, result, is_replay) {
            (OAuthGrantType::RefreshToken, _, true) => (
                "oauth.token.refresh.replay_detected",
                "oauth refresh token replay detected",
                Severity::Warn,
                "WARN",
            ),
            (OAuthGrantType::AuthorizationCode, OAuthTokenResult::Success, _) => (
                "oauth.token.authorization_code.completed",
                "oauth authorization_code token issued",
                Severity::Info,
                "INFO",
            ),
            (OAuthGrantType::RefreshToken, OAuthTokenResult::Success, _) => (
                "oauth.token.refresh.completed",
                "oauth refresh_token rotated",
                Severity::Info,
                "INFO",
            ),
            (OAuthGrantType::AuthorizationCode, OAuthTokenResult::Error, _) => (
                "oauth.token.authorization_code.completed",
                "oauth authorization_code exchange failed",
                Severity::Warn,
                "WARN",
            ),
            (OAuthGrantType::RefreshToken, OAuthTokenResult::Error, _) => (
                "oauth.token.refresh.completed",
                "oauth refresh_token exchange failed",
                Severity::Warn,
                "WARN",
            ),
            (OAuthGrantType::Unsupported, _, _) => (
                "oauth.token.unsupported_grant",
                "oauth token unsupported grant type",
                Severity::Warn,
                "WARN",
            ),
            (OAuthGrantType::Missing, _, _) => (
                "oauth.token.request_rejected",
                "oauth token request rejected",
                Severity::Warn,
                "WARN",
            ),
        };

        let mut record = inst.logger.create_log_record();
        record.set_event_name(event_name);
        record.set_severity_number(sev_num);
        record.set_severity_text(sev_text);
        record.set_body(AnyValue::from(body));
        record.add_attribute("grant_type", grant_type.as_str());
        record.add_attribute("result", result.as_str());
        record.add_attribute("error_class", error_class.as_str());
        record.add_attribute("client_family", client_family.as_str());
        inst.logger.emit(record);
    }

    /// Record one MCP OAuth bearer token verification outcome.
    pub fn record_mcp_verify(&self, result: OAuthTokenResult, error_class: OAuthErrorClass) {
        let Some(inst) = &self.inner else {
            return;
        };
        inst.mcp_verify_requests.add(
            1,
            &[
                KeyValue::new("result", result.as_str()),
                KeyValue::new("error_class", error_class.as_str()),
            ],
        );

        let mut record = inst.logger.create_log_record();
        record.set_event_name("oauth.mcp_verify.completed");
        let (sev_num, sev_text) = match result {
            OAuthTokenResult::Success => (Severity::Info, "INFO"),
            OAuthTokenResult::Error => (Severity::Warn, "WARN"),
        };
        record.set_severity_number(sev_num);
        record.set_severity_text(sev_text);
        record.set_body(AnyValue::from("mcp oauth token verification completed"));
        record.add_attribute("result", result.as_str());
        record.add_attribute("error_class", error_class.as_str());
        inst.logger.emit(record);
    }
}
