//! `chrome.view-subscribe` Protocol Unit (#5309).

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::{
        ChromeOutcomeCode, ChromeViewFrame, ChromeViewStreamMode, ChromeViewportMetrics,
    };

    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeViewSubscribeRequestV1 {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub agent_id: Option<String>,
        pub chrome_id: String,
        pub expected_instance_id: String,
        pub tab_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub max_width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub max_height: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub quality: Option<u8>,
    }

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeViewSubscribeResponseV1 {
        pub outcome: ChromeOutcomeCode,
        pub agent_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub subscription_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub mode: Option<ChromeViewStreamMode>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub document_epoch: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub viewport: Option<ChromeViewportMetrics>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub initial_frame: Option<ChromeViewFrame>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }
}

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub const WIRE: &str = "chrome.view-subscribe";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
