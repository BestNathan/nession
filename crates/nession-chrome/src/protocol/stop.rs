//! `chrome.stop` Protocol Unit.

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::{ChromeInstanceView, ChromeOutcomeCode};

    /// Request to stop a running managed Chrome instance.
    ///
    /// External instances cannot be stopped (returns `unsupported`).
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    #[serde(deny_unknown_fields)]
    pub struct ChromeStopRequestV1 {
        /// Target Agent identifier (from `nession_server_list_agents`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub agent_id: Option<String>,
        /// Persistent Agent-scoped Chrome resource ID (from `nession_chrome_list`).
        pub chrome_id: String,
        /// Active Chrome generation ID (from `nession_chrome_status` or `nession_chrome_list`). Required when stopping a running managed instance; omitting it on a running instance returns `stale`/`conflict`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub expected_instance_id: Option<String>,
    }

    /// Response for `chrome.stop`.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeStopResponseV1 {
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

pub const WIRE: &str = "chrome.stop";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
