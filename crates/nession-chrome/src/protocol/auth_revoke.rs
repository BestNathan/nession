//! `chrome.auth-revoke` Protocol Unit (#5712).
//!
//! Human-only policy revocation unit. NEVER exposed as an MCP tool.

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::ChromeOutcomeCode;

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeAuthRevokeRequestV1 {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub agent_id: Option<String>,
        pub chrome_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub expected_instance_id: Option<String>,
        /// Exact normalized origin to revoke; `None` revokes all origins for this profile.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub origin: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub reason: Option<String>,
        /// Overwritten server-side from the authenticated human client session.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub authenticated_principal: Option<String>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeAuthRevokeResponseV1 {
        pub outcome: ChromeOutcomeCode,
        pub agent_id: String,
        pub chrome_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub policy_revision: Option<u64>,
        pub detached_tab_count: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }
}

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub const WIRE: &str = "chrome.auth-revoke";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
