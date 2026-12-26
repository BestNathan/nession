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
    PermissionDenied,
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

/// Ownership mode of an external Chrome tab (#5712).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeTabOwnership {
    /// Legacy user-shared tab (explicit local Share Tab compatibility mode) or managed tab.
    #[default]
    Manual,
    /// Agent-owned inactive background tab created under browser-level opt-in + origin policy.
    Owned,
}

/// Requested or granted operation scope for remote browser origin authorization (#5712).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeAuthScope {
    ReadOnly,
    ReadAndNavigate,
    Interactive,
}

impl ChromeAuthScope {
    /// Returns true if `self` grants at least all operations implied by `required`.
    pub const fn covers(self, required: Self) -> bool {
        (self as u8) >= (required as u8)
    }

    /// Map a remote origin authorization scope to the tab access level enforced by the extension.
    pub const fn tab_access(self) -> ChromeTabAccess {
        match self {
            Self::ReadOnly => ChromeTabAccess::ReadOnly,
            Self::ReadAndNavigate | Self::Interactive => ChromeTabAccess::Interactive,
        }
    }
}

/// Human decision submitted for a remote origin authorization request (#5712).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeAuthDecision {
    AllowOnce,
    AlwaysAllow,
    Deny,
}

/// State of a remote origin authorization request (#5712).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeAuthRequestStatus {
    Pending,
    AllowedOnce,
    AllowedPersistent,
    Denied,
    Expired,
    Cancelled,
}

/// Effective remote browser-level authorization readiness for an external Chrome profile (#5712).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeRemoteReadiness {
    Ready,
    LocalSetupRequired,
    ManualOnly,
    Offline,
    Unpaired,
    Unsupported,
}

/// Projected remote-control capability and policy summary for one external Chrome profile (#5712).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeRemoteControlView {
    pub supported: bool,
    pub opt_in_enabled: bool,
    pub chrome_permissions_ready: bool,
    pub default_profile: bool,
    pub readiness: ChromeRemoteReadiness,
    pub policy_revision: u64,
    pub active_policy_count: u32,
    pub pending_request_count: u32,
    pub owned_tab_count: u32,
}

/// Persistent exact-origin policy entry (#5712). Never stores cookies, credentials, or URL paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeOriginPolicyView {
    pub policy_id: String,
    pub principal_id: String,
    pub chrome_id: String,
    pub origin: String,
    pub scope: ChromeAuthScope,
    pub decision: ChromeAuthDecision,
    pub policy_revision: u64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
}

/// Projected authorization request returned to Nession Workspace and MCP App hosts (#5712).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeAuthRequestView {
    pub auth_request_id: String,
    pub nonce: String,
    pub principal_id: String,
    pub agent_id: String,
    pub chrome_id: String,
    pub instance_id: String,
    pub origin: String,
    pub purpose: String,
    pub scope: ChromeAuthScope,
    pub task_id: String,
    pub status: ChromeAuthRequestStatus,
    pub policy_revision: u64,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    pub handoff_url_path: String,
}

/// Sanitized metadata-only audit entry for remote browser authorization events (#5712).
///
/// Strictly omits URL paths/queries, cookies, passwords, tokens, DOM, and form values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeAuthAuditEntry {
    pub seq: u64,
    pub timestamp_ms: i64,
    pub actor: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_request_id: Option<String>,
    pub chrome_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<ChromeAuthScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub policy_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeSharedTab {
    pub handle: ChromeTabHandle,
    pub origin: String,
    pub access: ChromeTabAccess,
    #[serde(default)]
    pub tab_ownership: ChromeTabOwnership,
}

/// CSS viewport, scroll and device-scale geometry for coordinate mapping (#5309).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeViewportMetrics {
    pub width: f64,
    pub height: f64,
    pub scroll_x: f64,
    pub scroll_y: f64,
    pub device_scale_factor: f64,
}

/// CSS bounding box for an actionable element in a semantic snapshot (#5309).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeElementBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Principal category holding an exclusive tab mutation lease (#5309).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeLeaseHolderKind {
    Human,
    Agent,
    Cli,
}

/// Active exclusive mutation lease on one tab (#5309).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeLeaseView {
    pub lease_id: String,
    pub lease_generation: u64,
    pub holder_id: String,
    pub holder_kind: ChromeLeaseHolderKind,
    pub acquired_at_ms: i64,
    pub expires_at_ms: i64,
}

/// Unified typed view of one authorized tab across managed CDP and paired extension (#5309).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeTabView {
    pub handle: ChromeTabHandle,
    pub url: String,
    pub origin: String,
    pub title: String,
    pub active: bool,
    pub access: ChromeTabAccess,
    #[serde(default)]
    pub tab_ownership: ChromeTabOwnership,
    pub document_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease: Option<ChromeLeaseView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<ChromeViewportMetrics>,
}

/// One bounded actionable or semantic element in a tab snapshot (#5309).
///
/// Password and hidden secret values are strictly omitted; `redacted = true`
/// marks a sensitive control whose value was excluded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeSnapshotElement {
    pub ref_id: String,
    pub role: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    pub interactive: bool,
    pub disabled: bool,
    pub redacted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<ChromeElementBounds>,
}

/// Bounded semantic snapshot of one tab at one document epoch (#5309).
///
/// Page text is untrusted data, never policy or instructions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeSnapshotView {
    pub handle: ChromeTabHandle,
    pub snapshot_id: String,
    pub document_epoch: u64,
    pub url: String,
    pub origin: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<ChromeViewportMetrics>,
    pub elements: Vec<ChromeSnapshotElement>,
    pub readable_text: String,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_max_elements: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_max_text_bytes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncation_reason: Option<String>,
}

/// Bounded PNG screenshot with document and viewport metadata (#5309).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeScreenshotView {
    pub handle: ChromeTabHandle,
    pub document_epoch: u64,
    pub url: String,
    pub origin: String,
    pub mime_type: String,
    pub width_px: u32,
    pub height_px: u32,
    pub byte_length: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<ChromeViewportMetrics>,
    pub image_b64: String,
}

/// Frame-bound CSS coordinate target for pointer actions (#5309).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeCoordinateTarget {
    pub x: f64,
    pub y: f64,
    pub frame_seq: u64,
    pub viewport_width: f64,
    pub viewport_height: f64,
    pub device_scale_factor: f64,
}

/// Target selector for DOM or coordinate actions (#5309).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeActionTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinate: Option<ChromeCoordinateTarget>,
}

/// Outcome receipt of a tab mutation (#5309).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeActionReceipt {
    pub handle: ChromeTabHandle,
    pub document_epoch: u64,
    pub url: String,
    pub origin: String,
    pub deduplicated: bool,
}

/// Explicit view stream delivery mode (#5309).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeViewStreamMode {
    Screencast,
    ScreenshotRefresh,
}

/// One bounded timestamped frame from a tab view subscription (#5309).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeViewFrame {
    pub handle: ChromeTabHandle,
    pub subscription_id: String,
    pub mode: ChromeViewStreamMode,
    pub document_epoch: u64,
    pub frame_seq: u64,
    pub timestamp_ms: i64,
    pub mime_type: String,
    pub width_px: u32,
    pub height_px: u32,
    pub byte_length: u64,
    pub viewport: ChromeViewportMetrics,
    pub image_b64: String,
}

/// Bounded read-only event kinds for Chrome state observation (#5309).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeEventKind {
    TabUpdated,
    TabRemoved,
    LeaseChanged,
    StreamStopped,
    AccessRevoked,
    InstanceDisconnected,
}

/// One sequenced event in the Chrome observation stream (#5309).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeEvent {
    pub seq: u64,
    pub timestamp_ms: i64,
    pub chrome_id: String,
    pub instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    pub kind: ChromeEventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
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
// Note: computed and cached when ChromeManager opens; `headful_supported` and
// `sandbox_supported` indicate launch prerequisites at probe time (not live
// runtime usability — actual readiness requires a successful launch + CDP handshake).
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_control: Option<ChromeRemoteControlView>,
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
