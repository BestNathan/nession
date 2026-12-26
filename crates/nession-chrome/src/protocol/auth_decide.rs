//! `chrome.auth-decide` Protocol Unit (#5712).
//!
//! Human-only decision unit. NEVER exposed as an MCP tool so an assistant or
//! webpage cannot self-approve browser origin access.

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::{
        ChromeAuthDecision, ChromeAuthRequestView, ChromeAuthScope, ChromeOutcomeCode,
    };

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeAuthDecideRequestV1 {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub agent_id: Option<String>,
        pub chrome_id: String,
        pub expected_instance_id: String,
        pub auth_request_id: String,
        pub nonce: String,
        pub origin: String,
        pub scope: ChromeAuthScope,
        pub decision: ChromeAuthDecision,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub idempotency_key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub once_ttl_ms: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub reason: Option<String>,
        /// Overwritten server-side from the authenticated human client session.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub authenticated_principal: Option<String>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeAuthDecideResponseV1 {
        pub outcome: ChromeOutcomeCode,
        pub agent_id: String,
        pub chrome_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub request: Option<ChromeAuthRequestView>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }
}

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub const WIRE: &str = "chrome.auth-decide";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
