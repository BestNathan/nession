//! Core domain types for Agent-owned Chrome instance lifecycle (#5307).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
#[cfg(feature = "codegen")]
use ts_rs::TS;

/// Maximum length for opaque Chrome / instance / tab identifiers.
pub const MAX_OPAQUE_ID_LEN: usize = 64;
/// Maximum length for user-facing instance display names.
pub const MAX_DISPLAY_NAME_LEN: usize = 128;

/// Validate an opaque Agent-scoped identifier (`chrome_id`, `instance_id`, `tab_id`).
///
/// Allows lowercase ASCII letters, digits, `.`, `_`, `-` (3..=64 chars),
/// starting with an ASCII alphanumeric character and never containing `..`.
pub fn is_valid_opaque_id(id: &str) -> bool {
    let len = id.len();
    if !(3..=MAX_OPAQUE_ID_LEN).contains(&len) {
        return false;
    }
    if id.contains("..") {
        return false;
    }
    let mut bytes = id.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return false;
    }
    bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

/// Validate a human-readable Chrome instance display name.
pub fn validate_display_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("display_name must not be empty".to_string());
    }
    if trimmed.len() > MAX_DISPLAY_NAME_LEN {
        return Err(format!(
            "display_name exceeds maximum length ({MAX_DISPLAY_NAME_LEN})"
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err("display_name must not contain control characters".to_string());
    }
    Ok(trimmed.to_string())
}

/// Who owns the Chrome process and user profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeOwnership {
    /// User-owned Chrome connected via local extension (#5308). Never killed or purged.
    External,
    /// Agent-launched isolated Chrome with private `user-data-dir`.
    Managed,
}

/// Launch/display mode for a Chrome instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeMode {
    Headful,
    Headless,
    Unknown,
}

/// Control transport between Agent and Chrome instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeTransport {
    Extension,
    Cdp,
}

/// Profile storage persistence policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromePersistence {
    /// Managed instance retains its private `user-data-dir` across stop/restart.
    Persistent,
    /// Managed instance cleans its private `user-data-dir` on stop/delete.
    Ephemeral,
    /// User-owned external profile; Agent never touches or deletes profile files.
    External,
}

/// Process/instance lifecycle state (distinct from transport connection).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeLifecycleState {
    Starting,
    Running,
    Stopping,
    Stopped,
    Error,
}

/// Transport/connection observation (distinct from process lifecycle).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeConnectionState {
    Connected,
    Connecting,
    Offline,
    Unavailable,
    Replaced,
}

/// Supported lifecycle operations for a Chrome instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeOperation {
    Start,
    Stop,
    Delete,
    Purge,
    Disconnect,
}

/// Typed outcome code for all `chrome.*` Protocol Units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeOutcomeCode {
    Ok,
    Unsupported,
    Offline,
    Conflict,
    Stale,
    Unavailable,
    NotFound,
    InvalidRequest,
    QuotaExceeded,
    ConfirmationRequired,
}

/// Stable opaque handle for a tab within one Chrome instance generation.
///
/// Native Chrome tab IDs and CDP target IDs remain strictly inside adapters.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeTabHandle {
    pub chrome_id: String,
    pub instance_id: String,
    pub tab_id: String,
}

/// A grant authorized by the local external adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeTabAccess {
    ReadOnly,
    Interactive,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeSharedTab {
    pub handle: ChromeTabHandle,
    pub origin: String,
    pub access: ChromeTabAccess,
}

/// Redacted process and runtime birth diagnostics (no credentials or profile data).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeDiagnostics {
    pub pid: Option<u32>,
    pub started_at_ms: Option<i64>,
    pub executable_version: Option<String>,
    pub sandbox_enabled: bool,
    pub last_error: Option<String>,
}

/// Host Chrome runtime capability probe summary (redacted, read-only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeRuntimeAvailability {
    pub executable_found: bool,
    pub executable_version: Option<String>,
    pub headless_supported: bool,
    pub headful_supported: bool,
    pub sandbox_supported: bool,
    pub issues: Vec<String>,
}

/// Typed view of one Agent-local Chrome instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeInstanceView {
    pub agent_id: String,
    pub chrome_id: String,
    pub instance_id: Option<String>,
    pub display_name: String,
    pub ownership: ChromeOwnership,
    pub mode: ChromeMode,
    pub transport: ChromeTransport,
    pub persistence: ChromePersistence,
    pub lifecycle: ChromeLifecycleState,
    pub connection: ChromeConnectionState,
    pub supported_operations: Vec<ChromeOperation>,
    pub shared_tabs: Vec<ChromeSharedTab>,
    pub diagnostics: ChromeDiagnostics,
}

/// Compute the supported operations for an instance from its ownership and state.
pub fn supported_operations_for(
    ownership: ChromeOwnership,
    persistence: ChromePersistence,
    lifecycle: ChromeLifecycleState,
    connection: ChromeConnectionState,
) -> Vec<ChromeOperation> {
    match ownership {
        ChromeOwnership::External => {
            if matches!(
                connection,
                ChromeConnectionState::Connected | ChromeConnectionState::Connecting
            ) {
                vec![ChromeOperation::Disconnect]
            } else {
                Vec::new()
            }
        }
        ChromeOwnership::Managed => {
            let mut ops = Vec::new();
            match lifecycle {
                ChromeLifecycleState::Running => {
                    ops.push(ChromeOperation::Stop);
                }
                ChromeLifecycleState::Stopped | ChromeLifecycleState::Error => {
                    ops.push(ChromeOperation::Start);
                }
                ChromeLifecycleState::Starting | ChromeLifecycleState::Stopping => {}
            }
            ops.push(ChromeOperation::Delete);
            if persistence == ChromePersistence::Persistent {
                ops.push(ChromeOperation::Purge);
            }
            ops
        }
    }
}
