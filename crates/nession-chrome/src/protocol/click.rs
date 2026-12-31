//! `chrome.click` Protocol Unit (#5309).

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::{ChromeActionReceipt, ChromeActionTarget, ChromeOutcomeCode};

    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    #[serde(deny_unknown_fields)]
    pub struct ChromeClickRequestV1 {
        /// Target Agent identifier (from `nession_server_list_agents`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub agent_id: Option<String>,
        /// Persistent Agent-scoped Chrome resource ID (from `nession_chrome_list`).
        pub chrome_id: String,
        /// Active Chrome process/connection generation ID (from `nession_chrome_status` or `nession_chrome_list`).
        pub expected_instance_id: String,
        /// Opaque authorized tab identifier within this Chrome generation (from `nession_chrome_tabs`).
        pub tab_id: String,
        /// Document epoch last observed on the tab (from `nession_chrome_tabs` or `nession_chrome_snapshot`). A stale epoch returns `conflict`.
        pub expected_document_epoch: u64,
        /// Exclusive tab mutation lease ID obtained from `nession_chrome_lease_acquire`.
        pub lease_id: String,
        /// Monotonic lease generation fence obtained from `nession_chrome_lease_acquire`.
        pub lease_generation: u64,
        /// DOM element ref (`snapshot_id` + `element_ref` from `nession_chrome_snapshot`) or frame-bound CSS coordinate target.
        pub target: ChromeActionTarget,
        /// Optional mouse button (`left`, `right`, or `middle`; default `left`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub button: Option<String>,
        /// Optional number of clicks (1..=3; default `1`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub click_count: Option<u8>,
        /// Optional caller-supplied idempotency key used to deduplicate retried mutations.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub request_id: Option<String>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeClickResponseV1 {
        /// Typed operation outcome code.
        pub outcome: ChromeOutcomeCode,
        /// Target Agent identifier (from `nession_server_list_agents`).
        pub agent_id: String,
        /// Action receipt confirming resulting tab handle, document epoch, URL, and deduplication status.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub receipt: Option<ChromeActionReceipt>,
        /// Redacted error description when `outcome` is not `ok`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }
}

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub const WIRE: &str = "chrome.click";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
