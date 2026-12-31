//! `chrome.tab-open` Protocol Unit (#5309, simplified in #5767).

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::{ChromeOutcomeCode, ChromeTabView};

    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    #[serde(deny_unknown_fields)]
    pub struct ChromeTabOpenRequestV1 {
        /// Target Agent identifier (from `nession_server_list_agents`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub agent_id: Option<String>,
        /// Persistent Agent-scoped Chrome resource ID (from `nession_chrome_list`).
        pub chrome_id: String,
        /// Active Chrome process/connection generation ID (from `nession_chrome_status` or `nession_chrome_list`).
        pub expected_instance_id: String,
        /// Target HTTP/HTTPS URL (subject to the optional domain allowlist on paired external profiles).
        pub url: String,
        /// Whether to focus the newly opened tab (default `false`).
        #[serde(default)]
        pub activate: bool,
        /// Optional caller-supplied idempotency key used to deduplicate retried mutations.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub request_id: Option<String>,
    }

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeTabOpenResponseV1 {
        /// Typed operation outcome code.
        pub outcome: ChromeOutcomeCode,
        /// Target Agent identifier (from `nession_server_list_agents`).
        pub agent_id: String,
        /// Created or updated authorized tab view, when available.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub tab: Option<ChromeTabView>,
        /// Redacted error description when `outcome` is not `ok`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }
}

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub const WIRE: &str = "chrome.tab-open";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
