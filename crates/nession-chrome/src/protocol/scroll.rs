//! `chrome.scroll` Protocol Unit (#5309).

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::{ChromeActionReceipt, ChromeOutcomeCode};

    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeScrollRequestV1 {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub agent_id: Option<String>,
        pub chrome_id: String,
        pub expected_instance_id: String,
        pub tab_id: String,
        pub expected_document_epoch: u64,
        pub lease_id: String,
        pub lease_generation: u64,
        pub delta_x: f64,
        pub delta_y: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub x: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub y: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub request_id: Option<String>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeScrollResponseV1 {
        pub outcome: ChromeOutcomeCode,
        pub agent_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub receipt: Option<ChromeActionReceipt>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }
}

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub const WIRE: &str = "chrome.scroll";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
