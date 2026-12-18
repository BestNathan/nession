//! `chrome.status` Protocol Unit.

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::{ChromeInstanceView, ChromeOutcomeCode, ChromeRuntimeAvailability};

    /// Request status for one Chrome instance (or runtime availability if omitted).
    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeStatusRequestV1 {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub agent_id: Option<String>,
        pub chrome_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub expected_instance_id: Option<String>,
    }

    /// Response for `chrome.status`.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeStatusResponseV1 {
        pub outcome: ChromeOutcomeCode,
        pub agent_id: String,
        pub availability: ChromeRuntimeAvailability,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub instance: Option<ChromeInstanceView>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }
}

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub const WIRE: &str = "chrome.status";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
