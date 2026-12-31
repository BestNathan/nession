//! `chrome.lease-acquire` Protocol Unit (#5309).

pub mod v1 {
    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    #[cfg(feature = "codegen")]
    use ts_rs::TS;

    use crate::model::{ChromeLeaseHolderKind, ChromeLeaseView, ChromeOutcomeCode};

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    #[serde(deny_unknown_fields)]
    pub struct ChromeLeaseAcquireRequestV1 {
        /// Target Agent identifier (from `nession_server_list_agents`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub agent_id: Option<String>,
        /// Persistent Agent-scoped Chrome resource ID (from `nession_chrome_list`).
        pub chrome_id: String,
        /// Active Chrome process/connection generation ID (from `nession_chrome_status` or `nession_chrome_list`).
        pub expected_instance_id: String,
        /// Opaque authorized tab identifier within this Chrome generation (from `nession_chrome_tabs`).
        pub tab_id: String,
        /// Caller-supplied identifier for the principal acquiring the exclusive tab lease.
        pub holder_id: String,
        /// Principal category acquiring the lease (`agent`, `human`, or `cli`).
        pub holder_kind: ChromeLeaseHolderKind,
        /// Optional lease duration in milliseconds (1000..=600000).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub ttl_ms: Option<u64>,
        /// Force-takeover an existing lease held by another controller (default `false`; requires authorization).
        #[serde(default)]
        pub takeover: bool,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[cfg_attr(feature = "codegen", derive(TS))]
    pub struct ChromeLeaseAcquireResponseV1 {
        /// Typed operation outcome code.
        pub outcome: ChromeOutcomeCode,
        /// Target Agent identifier (from `nession_server_list_agents`).
        pub agent_id: String,
        /// Acquired or active exclusive tab mutation lease view.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub lease: Option<ChromeLeaseView>,
        /// Current lease holder view when acquisition was refused due to an active lease.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub current_holder: Option<ChromeLeaseView>,
        /// Redacted error description when `outcome` is not `ok`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }
}

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub const WIRE: &str = "chrome.lease-acquire";

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    super::v1_descriptor(WIRE)
}
