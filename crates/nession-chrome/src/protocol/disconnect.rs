//! `chrome.disconnect` Protocol Unit.

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::{ChromeInstanceView, ChromeOutcomeCode};

    /// Request to disconnect an external Chrome instance without killing the
    /// user's browser process or removing any profile data.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeDisconnectRequestV1 {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub agent_id: Option<String>,
        pub chrome_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub expected_instance_id: Option<String>,
    }

    /// Response for `chrome.disconnect`.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeDisconnectResponseV1 {
        pub outcome: ChromeOutcomeCode,
        pub agent_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub instance: Option<ChromeInstanceView>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }
}

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub const WIRE: &str = "chrome.disconnect";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
