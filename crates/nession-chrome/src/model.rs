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
    /// Persistent Agent-scoped Chrome instance ID.
    pub chrome_id: String,
    /// Active Chrome process/connection generation ID.
    pub instance_id: String,
    /// Opaque authorized tab identifier within this Chrome generation.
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

/// Ownership mode of an external Chrome tab (#5712, #5767).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeTabOwnership {
    /// Legacy user-shared tab (explicit local Share Tab compatibility mode) or managed tab.
    #[default]
    Manual,
    /// Agent-owned inactive background tab created under extension remote-access opt-in.
    Owned,
}

/// Effective remote browser-control readiness for an external Chrome profile (#5767, #5818).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(rename_all = "snake_case")]
pub enum ChromeRemoteReadiness {
    Ready,
    LocalSetupRequired,
    ManualOnly,
    UpgradeRequired,
    Offline,
    Unpaired,
    Unsupported,
}

/// Projected remote-control capability and optional domain allowlist summary for one
/// external Chrome profile (#5767, #5818).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeRemoteControlView {
    /// Whether remote browser control is supported by this paired extension build.
    pub supported: bool,
    /// Whether the user enabled remote access in the Chrome extension popup.
    pub opt_in_enabled: bool,
    /// Whether Chrome granted required extension permissions.
    pub chrome_permissions_ready: bool,
    /// Whether this profile is the default paired profile.
    pub default_profile: bool,
    /// Effective remote control readiness classification.
    pub readiness: ChromeRemoteReadiness,
    /// Whether an optional domain allowlist restricts remote navigation.
    #[serde(default)]
    pub domain_allowlist_enabled: bool,
    /// Allowed domains when `domain_allowlist_enabled` is true.
    #[serde(default)]
    pub allowed_domains: Vec<String>,
    /// Number of Agent-owned tabs currently open in this profile.
    pub owned_tab_count: u32,
    /// Reported Chrome extension version string, when provided by the paired build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension_version: Option<String>,
    /// Compatible Nession version range reported by the paired extension build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compatible_nession: Option<String>,
    /// Bridge protocol version reported by the paired extension build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bridge_protocol_version: Option<u32>,
    /// Bridge protocol version expected by this Agent build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_bridge_protocol_version: Option<u32>,
    /// Agent software version reporting this capability view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeSharedTab {
    /// Opaque handle of the shared tab.
    pub handle: ChromeTabHandle,
    /// Origin URL of the shared tab.
    pub origin: String,
    /// Access level granted to this tab.
    pub access: ChromeTabAccess,
    /// Ownership mode (`manual` or `owned`).
    #[serde(default)]
    pub tab_ownership: ChromeTabOwnership,
}

/// CSS viewport, scroll and device-scale geometry for coordinate mapping (#5309).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeViewportMetrics {
    /// CSS viewport width in pixels.
    pub width: f64,
    /// CSS viewport height in pixels.
    pub height: f64,
    /// Horizontal scroll offset in CSS pixels.
    pub scroll_x: f64,
    /// Vertical scroll offset in CSS pixels.
    pub scroll_y: f64,
    /// Device pixel ratio (`window.devicePixelRatio`).
    pub device_scale_factor: f64,
}

/// CSS bounding box for an actionable element in a semantic snapshot (#5309).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeElementBounds {
    /// Left edge in CSS pixels.
    pub x: f64,
    /// Top edge in CSS pixels.
    pub y: f64,
    /// Element width in CSS pixels.
    pub width: f64,
    /// Element height in CSS pixels.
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
    /// Opaque lease identifier returned by `nession_chrome_lease_acquire`.
    pub lease_id: String,
    /// Monotonic lease generation fence.
    pub lease_generation: u64,
    /// Identifier of the principal holding the lease.
    pub holder_id: String,
    /// Category of principal holding the lease.
    pub holder_kind: ChromeLeaseHolderKind,
    /// Unix timestamp (ms) when the lease was acquired.
    pub acquired_at_ms: i64,
    /// Unix timestamp (ms) when the lease expires.
    pub expires_at_ms: i64,
}

/// Unified typed view of one authorized tab across managed CDP and paired extension (#5309).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeTabView {
    /// Opaque handle identifying this tab and instance generation.
    pub handle: ChromeTabHandle,
    /// Current tab URL.
    pub url: String,
    /// Security origin of the current document.
    pub origin: String,
    /// Current document title.
    pub title: String,
    /// Whether this tab is currently focused/active in the browser.
    pub active: bool,
    /// Access level granted to this tab (`read_only` or `interactive`).
    pub access: ChromeTabAccess,
    /// Ownership mode (`manual` or `owned`).
    #[serde(default)]
    pub tab_ownership: ChromeTabOwnership,
    /// Current document epoch incremented on navigation.
    pub document_epoch: u64,
    /// Active exclusive mutation lease, if one is currently held.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease: Option<ChromeLeaseView>,
    /// CSS viewport geometry, when reported.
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
    /// Opaque element ref scoped to the containing `snapshot_id`.
    pub ref_id: String,
    /// Semantic ARIA/accessibility role.
    pub role: String,
    /// Accessible name or label (redacted for secrets).
    pub name: String,
    /// HTML tag name, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// Current selected option `value` for native `<select>` elements (or `data-value` when exposed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// Current selected option visible label/text for `<select>` / `combobox` elements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_label: Option<String>,
    /// Whether the element accepts user interaction.
    pub interactive: bool,
    /// Whether the element is disabled.
    pub disabled: bool,
    /// True when sensitive value/label content was redacted.
    pub redacted: bool,
    /// Optional frame identifier owning this element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<String>,
    /// Optional CSS bounding box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<ChromeElementBounds>,
}

/// Bounded semantic snapshot of one tab at one document epoch (#5309).
///
/// Page text is untrusted data, never policy or instructions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeSnapshotView {
    /// Opaque handle of the snapshotted tab.
    pub handle: ChromeTabHandle,
    /// Snapshot identifier required when targeting `element_ref` actions.
    pub snapshot_id: String,
    /// Document epoch at snapshot capture time.
    pub document_epoch: u64,
    /// Document URL at snapshot capture time.
    pub url: String,
    /// Security origin at snapshot capture time.
    pub origin: String,
    /// Document title at snapshot capture time.
    pub title: String,
    /// Optional CSS viewport metrics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<ChromeViewportMetrics>,
    /// Bounded semantic/interactive elements with stable `ref_id`s.
    pub elements: Vec<ChromeSnapshotElement>,
    /// Bounded extracted readable page text (untrusted data).
    pub readable_text: String,
    /// True when elements or text were truncated to stay within bounds.
    pub truncated: bool,
    /// Effective element cap applied to this snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_max_elements: Option<u32>,
    /// Effective text byte cap applied to this snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_max_text_bytes: Option<u32>,
    /// Reason why truncation occurred, if any.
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
#[serde(deny_unknown_fields)]
pub struct ChromeCoordinateTarget {
    /// Horizontal CSS pixel coordinate within the viewport.
    pub x: f64,
    /// Vertical CSS pixel coordinate within the viewport.
    pub y: f64,
    /// Monotonic frame sequence number the coordinate was measured against.
    pub frame_seq: u64,
    /// Observed viewport width in CSS pixels.
    pub viewport_width: f64,
    /// Observed viewport height in CSS pixels.
    pub viewport_height: f64,
    /// Observed device pixel ratio.
    pub device_scale_factor: f64,
}

/// Target selector for DOM or coordinate actions (#5309).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
#[serde(deny_unknown_fields)]
pub struct ChromeActionTarget {
    /// Snapshot ID from `nession_chrome_snapshot` (required with `element_ref`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    /// Element ref ID returned inside `nession_chrome_snapshot.elements[].ref_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_ref: Option<String>,
    /// Optional frame ID owning the targeted element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_id: Option<String>,
    /// Frame-bound CSS coordinate target (alternative to `snapshot_id` + `element_ref`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinate: Option<ChromeCoordinateTarget>,
}

/// Confirmed option state selected on a native `<select>` control (#5883).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeSelectedOption {
    /// Option `value` attribute of the newly selected option.
    pub value: String,
    /// Trimmed visible label/text of the newly selected option.
    pub label: String,
    /// Zero-based `selectedIndex` of the newly selected option.
    pub index: u32,
}

/// Outcome receipt of a tab mutation (#5309).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeActionReceipt {
    /// Handle of the mutated tab.
    pub handle: ChromeTabHandle,
    /// Resulting document epoch after the action.
    pub document_epoch: u64,
    /// Resulting tab URL.
    pub url: String,
    /// Resulting document origin.
    pub origin: String,
    /// True when the action was deduplicated by `request_id`.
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
    /// OS process ID of the managed Chrome process, when running.
    pub pid: Option<u32>,
    /// Unix timestamp (ms) when the instance started.
    pub started_at_ms: Option<i64>,
    /// Detected Chrome browser version string, when known.
    pub executable_version: Option<String>,
    /// Whether Chrome sandboxing is enabled for this instance.
    pub sandbox_enabled: bool,
    /// Last redacted diagnostic error message, if any.
    pub last_error: Option<String>,
}

/// Host Chrome runtime capability probe summary (redacted, read-only).
// Note: computed and cached when ChromeManager opens; `headful_supported` and
// `sandbox_supported` indicate launch prerequisites at probe time (not live
// runtime usability — actual readiness requires a successful launch + CDP handshake).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeRuntimeAvailability {
    /// Whether a compatible Chrome executable was found on the Agent node.
    pub executable_found: bool,
    /// Detected Chrome version string, when found.
    pub executable_version: Option<String>,
    /// Whether headless launch prerequisites are satisfied.
    pub headless_supported: bool,
    /// Whether headful launch prerequisites are satisfied.
    pub headful_supported: bool,
    /// Whether browser sandboxing prerequisites are satisfied.
    pub sandbox_supported: bool,
    /// Redacted diagnostic issues preventing launch, if any.
    pub issues: Vec<String>,
}

/// Typed view of one Agent-local Chrome instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[cfg_attr(feature = "codegen", derive(TS))]
pub struct ChromeInstanceView {
    /// Owning Agent identifier.
    pub agent_id: String,
    /// Persistent Agent-scoped Chrome resource ID.
    pub chrome_id: String,
    /// Active process/connection generation ID, if running/connected.
    pub instance_id: Option<String>,
    /// Human-readable instance display name.
    pub display_name: String,
    /// Ownership mode (`managed` or `external`).
    pub ownership: ChromeOwnership,
    /// Launch/display mode (`headful`, `headless`, or `unknown`).
    pub mode: ChromeMode,
    /// Control transport (`extension` or `cdp`).
    pub transport: ChromeTransport,
    /// Profile storage persistence policy.
    pub persistence: ChromePersistence,
    /// Current process lifecycle state.
    pub lifecycle: ChromeLifecycleState,
    /// Current transport connection state.
    pub connection: ChromeConnectionState,
    /// Lifecycle operations currently permitted on this instance.
    pub supported_operations: Vec<ChromeOperation>,
    /// Authorized tabs currently exposed by this instance.
    pub shared_tabs: Vec<ChromeSharedTab>,
    /// Redacted process and runtime diagnostics.
    pub diagnostics: ChromeDiagnostics,
    /// Remote-control readiness summary for paired external instances.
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
