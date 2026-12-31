//! `chrome.delete` Protocol Unit.

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::ChromeOutcomeCode;

    /// Request to delete a managed Chrome instance and clean its owned storage.
    ///
    /// Persistent profiles require `confirm_purge = true` to prevent accidental
    /// data loss. External instances are always refused (`unsupported`).
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    #[serde(deny_unknown_fields)]
    pub struct ChromeDeleteRequestV1 {
        /// Target Agent identifier (from `nession_server_list_agents`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub agent_id: Option<String>,
        /// Persistent Agent-scoped Chrome resource ID (from `nession_chrome_list`).
        pub chrome_id: String,
        /// Active Chrome process/connection generation ID (from `nession_chrome_status` or `nession_chrome_list`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub expected_instance_id: Option<String>,
        /// Must be true to confirm permanently deleting a stopped managed instance and its profile.
        #[serde(default)]
        pub confirm_purge: bool,
    }

    /// Response for `chrome.delete`.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeDeleteResponseV1 {
        /// Typed operation outcome code.
        pub outcome: ChromeOutcomeCode,
        /// Target Agent identifier (from `nession_server_list_agents`).
        pub agent_id: String,
        /// Persistent Agent-scoped Chrome resource ID (from `nession_chrome_list`).
        pub chrome_id: String,
        /// True when the instance's private `user-data-dir` profile was purged.
        pub purged_profile: bool,
        /// Redacted error description when `outcome` is not `ok`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }
}

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub const WIRE: &str = "chrome.delete";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
