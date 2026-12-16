//! `chrome.list` Protocol Unit.

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::{ChromeInstanceView, ChromeOutcomeCode, ChromeRuntimeAvailability};

    /// Request to list Agent-local Chrome instances and runtime availability.
    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeListRequestV1 {
        /// Optional explicit Agent scope check; mismatched agent_id is refused.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub agent_id: Option<String>,
    }

    /// Response for `chrome.list`.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeListResponseV1 {
        pub outcome: ChromeOutcomeCode,
        pub agent_id: String,
        pub availability: ChromeRuntimeAvailability,
        pub instances: Vec<ChromeInstanceView>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }
}

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub const WIRE: &str = "chrome.list";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
