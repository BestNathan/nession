//! `chrome.tab-activate` Protocol Unit (#5309).

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::{ChromeOutcomeCode, ChromeTabView};

    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeTabActivateRequestV1 {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub agent_id: Option<String>,
        pub chrome_id: String,
        pub expected_instance_id: String,
        pub tab_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub request_id: Option<String>,
    }

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeTabActivateResponseV1 {
        pub outcome: ChromeOutcomeCode,
        pub agent_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub tab: Option<ChromeTabView>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }
}

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub const WIRE: &str = "chrome.tab-activate";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
