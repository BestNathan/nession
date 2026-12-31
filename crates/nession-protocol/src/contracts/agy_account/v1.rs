//! `agy-account` v1 contracts — Server-managed encrypted AGY multi-account
//! library, managed native `agy login --no-browser` orchestration, host-local
//! observation & explicit-consent sync, and single-active-account Agent
//! delivery (#5835).
//!
//! Security & redaction invariants:
//! - Public/Web/App summaries ([`ServerAgyAccountSummary`]) never contain raw
//!   token bytes, base64 bundles, SHA-256 hashes, nonces, or ciphertexts.
//! - Secret-carrying internal payloads implement custom redacted `Debug`
//!   printing `"[REDACTED]"` for every sensitive field.
//! - Every Nession wire field is `snake_case`, and every `Option` field carries
//!   `#[serde(default, skip_serializing_if = "Option::is_none")]`.

use std::fmt;

use serde::{Deserialize, Serialize};

// ── Bounds & Canonical Wire Constants ────────────────────────────────────────

/// Maximum allowed length of an AGY account alias.
pub const AGY_ACCOUNT_ALIAS_MAX_LEN: usize = 64;

/// Default TTL in seconds for a managed `agy login --no-browser` flow (5 minutes).
pub const AGY_LOGIN_FLOW_DEFAULT_TTL_SECS: u64 = 300;

/// Maximum accepted length of an OAuth authorization code or callback URL.
pub const AGY_LOGIN_CODE_MAX_LEN: usize = 4096;

/// Canonical wire strings for Server-owned client Protocol Units.
pub const WIRE_SERVER_AGY_ACCOUNT_LIST: &str = "server.agy-account.list";
pub const WIRE_SERVER_AGY_ACCOUNT_LOGIN_START: &str = "server.agy-account.login-start";
pub const WIRE_SERVER_AGY_ACCOUNT_LOGIN_COMPLETE: &str = "server.agy-account.login-complete";
pub const WIRE_SERVER_AGY_ACCOUNT_LOGIN_CANCEL: &str = "server.agy-account.login-cancel";
pub const WIRE_SERVER_AGY_ACCOUNT_SYNC_FROM_AGENT: &str = "server.agy-account.sync-from-agent";
pub const WIRE_SERVER_AGY_ACCOUNT_ACTIVATE: &str = "server.agy-account.activate";
pub const WIRE_SERVER_AGY_ACCOUNT_UPDATE_ALIAS: &str = "server.agy-account.update-alias";
pub const WIRE_SERVER_AGY_ACCOUNT_DELETE: &str = "server.agy-account.delete";

/// Canonical wire strings for internal Server -> Agent Protocol Units.
/// These are never exposed to Web/App/MCP callers.
pub const WIRE_AGENT_AGY_ACCOUNT_HOST_STATUS: &str = "agent.agy-account.host-status";
pub const WIRE_AGENT_AGY_ACCOUNT_LOGIN_START: &str = "agent.agy-account.login-start";
pub const WIRE_AGENT_AGY_ACCOUNT_LOGIN_COMPLETE: &str = "agent.agy-account.login-complete";
pub const WIRE_AGENT_AGY_ACCOUNT_LOGIN_CANCEL: &str = "agent.agy-account.login-cancel";
pub const WIRE_AGENT_AGY_ACCOUNT_EXPORT_HOST_BUNDLE: &str = "agent.agy-account.export-host-bundle";
pub const WIRE_AGENT_AGY_ACCOUNT_ACTIVATE: &str = "agent.agy-account.activate";

// ── Shared Public (Non-Secret) Types ─────────────────────────────────────────

/// Lifecycle status of a Server-stored encrypted AGY account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ServerAgyAccountStatus {
    Active,
    NeedsReauth,
    Revoked,
}

impl ServerAgyAccountStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::NeedsReauth => "needs_reauth",
            Self::Revoked => "revoked",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "active" => Some(Self::Active),
            "needs_reauth" => Some(Self::NeedsReauth),
            "revoked" => Some(Self::Revoked),
            _ => None,
        }
    }
}

/// Non-secret summary of a Server-managed AGY account safe for Web/App/MCP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServerAgyAccountSummary {
    pub account_id: String,
    pub alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_version: Option<String>,
    pub bundle_generation: u64,
    pub status: ServerAgyAccountStatus,
    pub created_at: i64,
    pub updated_at: i64,
    pub in_use: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_agent_ids: Vec<String>,
}

/// Observed state of a host Agent's native `$HOME/.gemini/antigravity-cli/` sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum HostAgyAccountObservationStatus {
    SignedOut,
    Synced,
    Drifted,
    UnsyncedLocal,
}

/// Non-secret observation of a host Agent's active/signed-in AGY account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct HostAgyAccountStatus {
    pub agent_id: String,
    pub status: HostAgyAccountObservationStatus,
    pub agy_installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_bundle_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_agy_sessions: Vec<String>,
    pub active_agy_process_count: u32,
    pub observed_at: String,
}

/// Structured conflict details returned when another AGY account occupies a host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AgyAccountHostConflict {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occupying_account_id: Option<String>,
    pub occupying_alias: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub occupying_sessions: Vec<String>,
    pub occupying_process_count: u32,
}

/// Materialization target mode for Agent bundle delivery.
///
/// Decoupled from Server storage so future Linux Sandbox / container sessions
/// can bind-mount per-session bundles without changing Server or ENV semantics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum AgyMaterializationMode {
    #[default]
    HostHome,
    ContainerBindMount,
}

/// Stable machine-readable error classifications for Server AGY account operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ServerAgyAccountErrorKind {
    Unauthenticated,
    InvalidRequest,
    InvalidAlias,
    AliasConflict,
    NotFound,
    AgentOffline,
    AgyNotInstalled,
    LoginInProgress,
    LoginExpired,
    LoginFailed,
    ConsentRequired,
    AgyAccountInUse,
    AgyAccountRevoked,
    AgyAccountHostConflict,
    HostNotSignedIn,
    SecurityViolation,
    Unavailable,
    Internal,
}

impl ServerAgyAccountErrorKind {
    pub fn as_code(self) -> &'static str {
        match self {
            Self::Unauthenticated => "unauthenticated",
            Self::InvalidRequest => "invalid_request",
            Self::InvalidAlias => "invalid_agy_account_alias",
            Self::AliasConflict => "agy_account_alias_conflict",
            Self::NotFound => "agy_account_not_found",
            Self::AgentOffline => "agent_offline",
            Self::AgyNotInstalled => "agy_not_installed",
            Self::LoginInProgress => "agy_login_in_progress",
            Self::LoginExpired => "agy_login_expired",
            Self::LoginFailed => "agy_login_failed",
            Self::ConsentRequired => "agy_sync_consent_required",
            Self::AgyAccountInUse => "agy_account_in_use",
            Self::AgyAccountRevoked => "agy_account_revoked",
            Self::AgyAccountHostConflict => "agy_account_host_conflict",
            Self::HostNotSignedIn => "agy_host_not_signed_in",
            Self::SecurityViolation => "agy_security_violation",
            Self::Unavailable => "unavailable",
            Self::Internal => "internal",
        }
    }
}

/// Canonical alias validation (`^[a-z0-9][a-z0-9_-]{0,63}$`).
pub fn is_valid_agy_account_alias(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.len() > AGY_ACCOUNT_ALIAS_MAX_LEN {
        return false;
    }
    let first = bytes.first().copied().unwrap_or(0);
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

// ── Server-Owned Client Protocol Units (8) ───────────────────────────────────

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServerAgyAccountListPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServerAgyAccountListResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<ServerAgyAccountSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_status: Option<HostAgyAccountStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<ServerAgyAccountErrorKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServerAgyAccountLoginStartPayload {
    pub agent_id: String,
    pub alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reauth_account_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServerAgyAccountLoginStartResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<ServerAgyAccountErrorKind>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServerAgyAccountLoginCompletePayload {
    pub flow_id: String,
    pub code_or_callback_url: String,
}

impl fmt::Debug for ServerAgyAccountLoginCompletePayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerAgyAccountLoginCompletePayload")
            .field("flow_id", &self.flow_id)
            .field("code_or_callback_url", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServerAgyAccountLoginCompleteResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<ServerAgyAccountSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<ServerAgyAccountErrorKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServerAgyAccountLoginCancelPayload {
    pub flow_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServerAgyAccountLoginCancelResponsePayload {
    pub success: bool,
    pub cancelled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<ServerAgyAccountErrorKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServerAgyAccountSyncFromAgentPayload {
    pub agent_id: String,
    pub alias: String,
    pub explicit_consent: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overwrite_account_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServerAgyAccountSyncFromAgentResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<ServerAgyAccountSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_status: Option<HostAgyAccountStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<ServerAgyAccountErrorKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServerAgyAccountActivatePayload {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServerAgyAccountActivateResponsePayload {
    pub success: bool,
    pub already_active: bool,
    pub restarted_idle_server: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<ServerAgyAccountSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_status: Option<HostAgyAccountStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<AgyAccountHostConflict>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<ServerAgyAccountErrorKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServerAgyAccountUpdateAliasPayload {
    pub account_id: String,
    pub alias: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServerAgyAccountUpdateAliasResponsePayload {
    pub success: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<ServerAgyAccountSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<ServerAgyAccountErrorKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServerAgyAccountDeletePayload {
    pub account_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ServerAgyAccountDeleteResponsePayload {
    pub success: bool,
    pub deleted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<ServerAgyAccountErrorKind>,
}

// ── Internal Server -> Agent Protocol Units (6) ──────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AgentAgyAccountHostStatusPayload {
    pub request_id: String,
}

/// Internal Server <-> Agent reply for `agent.agy-account.host-status`.
/// `observed_bundle_sha256` must be stripped by the Server before returning to Web/App/MCP.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAgyAccountHostStatusResponse {
    pub host_status: HostAgyAccountStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_bundle_sha256: Option<String>,
}

impl fmt::Debug for AgentAgyAccountHostStatusResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentAgyAccountHostStatusResponse")
            .field("host_status", &self.host_status)
            .field(
                "observed_bundle_sha256",
                &self.observed_bundle_sha256.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AgentAgyAccountLoginStartPayload {
    pub request_id: String,
    pub flow_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_secs: Option<u64>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AgentAgyAccountLoginCompletePayload {
    pub request_id: String,
    pub flow_id: String,
    pub code_or_callback_url: String,
}

impl fmt::Debug for AgentAgyAccountLoginCompletePayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentAgyAccountLoginCompletePayload")
            .field("request_id", &self.request_id)
            .field("flow_id", &self.flow_id)
            .field("code_or_callback_url", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AgentAgyAccountLoginCancelPayload {
    pub request_id: String,
    pub flow_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AgentAgyAccountExportHostBundlePayload {
    pub request_id: String,
}

/// Internal Server -> Agent payload delivering a decrypted opaque token bundle.
/// Custom `Debug` strictly redacts token fields and hashes.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AgentAgyAccountActivatePayload {
    pub request_id: String,
    pub account_id: String,
    pub alias: String,
    pub bundle_generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_identity: Option<String>,
    pub unified_token_b64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unified_session_b64: Option<String>,
    #[serde(default)]
    pub mode: AgyMaterializationMode,
    /// When `true`, only record active synced metadata (after `sync_from_agent`)
    /// without rewriting host token files or restarting the shared server.
    #[serde(default)]
    pub record_sync_only: bool,
}

impl fmt::Debug for AgentAgyAccountActivatePayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgentAgyAccountActivatePayload")
            .field("request_id", &self.request_id)
            .field("account_id", &self.account_id)
            .field("alias", &self.alias)
            .field("bundle_generation", &self.bundle_generation)
            .field("display_identity", &self.display_identity)
            .field("unified_token_b64", &"[REDACTED]")
            .field(
                "unified_session_b64",
                &self.unified_session_b64.as_ref().map(|_| "[REDACTED]"),
            )
            .field("mode", &self.mode)
            .field("record_sync_only", &self.record_sync_only)
            .finish()
    }
}
