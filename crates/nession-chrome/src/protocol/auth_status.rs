//! `chrome.auth-status` Protocol Unit (#5712).

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::{
        ChromeAuthAuditEntry, ChromeAuthRequestView, ChromeOriginPolicyView, ChromeOutcomeCode,
        ChromeRemoteControlView,
    };

    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeAuthStatusRequestV1 {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub agent_id: Option<String>,
        pub chrome_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub expected_instance_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub audit_limit: Option<u32>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeAuthStatusResponseV1 {
        pub outcome: ChromeOutcomeCode,
        pub agent_id: String,
        pub chrome_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub instance_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub remote_control: Option<ChromeRemoteControlView>,
        #[serde(default)]
        pub policies: Vec<ChromeOriginPolicyView>,
        #[serde(default)]
        pub requests: Vec<ChromeAuthRequestView>,
        #[serde(default)]
        pub audit: Vec<ChromeAuthAuditEntry>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }
}

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub const WIRE: &str = "chrome.auth-status";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
