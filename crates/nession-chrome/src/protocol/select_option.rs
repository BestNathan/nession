//! `chrome.select-option` Protocol Unit (#5883).

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::{
        ChromeActionReceipt, ChromeActionTarget, ChromeOutcomeCode, ChromeSelectedOption,
    };

    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    #[serde(deny_unknown_fields)]
    pub struct ChromeSelectOptionRequestV1 {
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
        /// Snapshot element ref (`snapshot_id` + `element_ref` from `nession_chrome_snapshot`) identifying the `<select>` element.
        pub target: ChromeActionTarget,
        /// Exact option `value` attribute to select (mutually exclusive with `label` and `index`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub value: Option<String>,
        /// Visible option label/text to select (mutually exclusive with `value` and `index`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub label: Option<String>,
        /// Zero-based option index to select (mutually exclusive with `value` and `label`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub index: Option<u32>,
        /// Optional caller-supplied idempotency key used to deduplicate retried mutations.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub request_id: Option<String>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeSelectOptionResponseV1 {
        /// Typed operation outcome code.
        pub outcome: ChromeOutcomeCode,
        /// Target Agent identifier (from `nession_server_list_agents`).
        pub agent_id: String,
        /// Action receipt confirming resulting tab handle, document epoch, URL, and deduplication status.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub receipt: Option<ChromeActionReceipt>,
        /// Newly selected option `{ value, label, index }` read back from the `<select>`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub selected: Option<ChromeSelectedOption>,
        /// Redacted error description when `outcome` is not `ok`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }
}

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub const WIRE: &str = "chrome.select-option";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
