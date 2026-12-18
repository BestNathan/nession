//! `chrome.view-frame` Protocol Unit (#5309).

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::{ChromeOutcomeCode, ChromeViewFrame};

    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeViewFrameRequestV1 {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub agent_id: Option<String>,
        pub chrome_id: String,
        pub expected_instance_id: String,
        pub tab_id: String,
        pub subscription_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub after_frame_seq: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub ack_frame_seq: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub wait_ms: Option<u32>,
    }

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeViewFrameResponseV1 {
        pub outcome: ChromeOutcomeCode,
        pub agent_id: String,
        pub active: bool,
        pub dropped_frames: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub frame: Option<ChromeViewFrame>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub ended_reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }
}

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub const WIRE: &str = "chrome.view-frame";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
