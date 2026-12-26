//! `chrome.auth-request` Protocol Unit (#5712).

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::{
        ChromeAuthRequestView, ChromeAuthScope, ChromeOutcomeCode, ChromeRemoteReadiness,
    };

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeAuthRequestRequestV1 {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub agent_id: Option<String>,
        pub chrome_id: String,
        pub expected_instance_id: String,
        pub origin: String,
        pub purpose: String,
        pub scope: ChromeAuthScope,
        pub task_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub ttl_ms: Option<i64>,
        /// Server-stamped authenticated principal; ignored if spoofed by untrusted caller.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub authenticated_principal: Option<String>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeAuthRequestResponseV1 {
        pub outcome: ChromeOutcomeCode,
        pub agent_id: String,
        pub chrome_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub readiness: Option<ChromeRemoteReadiness>,
        pub authorized: bool,
        pub denied_previously: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub policy_revision: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub policy_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub request: Option<ChromeAuthRequestView>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }
}

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub const WIRE: &str = "chrome.auth-request";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
