//! `chrome.create` Protocol Unit.

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::{ChromeInstanceView, ChromeMode, ChromeOutcomeCode, ChromePersistence};

    /// Request to create (and optionally start) a managed Chrome instance.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    #[serde(deny_unknown_fields)]
    pub struct ChromeCreateRequestV1 {
        /// Target Agent identifier (from `nession_server_list_agents`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub agent_id: Option<String>,
        /// Human-readable display name for the new managed Chrome instance (1..=128 chars).
        pub display_name: String,
        /// Display mode for the managed Chrome instance (`headless` or `headful`).
        pub mode: ChromeMode,
        /// Profile storage policy (`persistent` retains private user-data-dir; `ephemeral` cleans on stop/delete).
        pub persistence: ChromePersistence,
        /// Whether to start the managed Chrome process immediately after creation.
        #[serde(default = "default_auto_start")]
        pub auto_start: bool,
    }

    fn default_auto_start() -> bool {
        true
    }

    /// Response for `chrome.create`.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeCreateResponseV1 {
        /// Typed operation outcome code.
        pub outcome: ChromeOutcomeCode,
        /// Target Agent identifier (from `nession_server_list_agents`).
        pub agent_id: String,
        /// Updated Chrome instance view, when available.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub instance: Option<ChromeInstanceView>,
        /// Redacted error description when `outcome` is not `ok`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }
}

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub const WIRE: &str = "chrome.create";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
