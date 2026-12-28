/// Define both transports from one argument declaration. The WebSocket
/// envelope adds the contract version, while MCP negotiates its own version.
macro_rules! request {
    ($request:ident, $arguments:ident, $fields:tt) => {
        request!(1, $request, $arguments, $fields);
    };
    ($version:literal, $request:ident, $arguments:ident, { $($(#[$meta:meta])* $field:ident: $type:ty),+ $(,)? }) => {
        #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
        #[cfg_attr(feature = "codegen", derive(ts_rs::TS))]
        #[serde(deny_unknown_fields)]
        pub struct $request {
            pub contract_version: u32,
            $($(#[$meta])* pub $field: $type,)+
        }

        #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
        #[serde(deny_unknown_fields)]
        pub struct $arguments {
            $($(#[$meta])* pub $field: $type,)+
        }

        impl From<$arguments> for $request {
            fn from(arguments: $arguments) -> Self {
                Self {
                    contract_version: $version,
                    $($field: arguments.$field,)+
                }
            }
        }

        impl $request {
            pub(crate) fn into_arguments(self) -> Result<$arguments, crate::Refusal> {
                if self.contract_version != $version {
                    return Err(crate::Refusal::Unsupported);
                }
                Ok($arguments {
                    $($field: self.$field,)+
                })
            }
        }
    };
}

pub mod cancel;
pub mod conversations;
pub mod enter;
pub mod exit;
pub mod messages;
pub mod providers;
pub mod status;
pub mod submit;

use nession_protocol::contracts::coding_agent::{
    WIRE_CANCEL, WIRE_CHANGES, WIRE_CONVERSATIONS, WIRE_ENTER, WIRE_EVENTS_SUBSCRIBE, WIRE_EXIT,
    WIRE_MESSAGES, WIRE_PERMISSIONS, WIRE_PERMISSION_RESPOND, WIRE_PROVIDERS, WIRE_RECEIPT,
    WIRE_STATUS, WIRE_SUBMIT,
};
use nession_protocol::{ContractDescriptor, ContractVersion, IdentityError, ProtocolDescriptor};

pub const OWNER: &str = "nession-coding-agent";

const WIRES: &[&str] = &[
    WIRE_PROVIDERS,
    WIRE_STATUS,
    WIRE_ENTER,
    WIRE_SUBMIT,
    WIRE_CANCEL,
    WIRE_EXIT,
    WIRE_CONVERSATIONS,
    WIRE_MESSAGES,
    WIRE_CHANGES,
    WIRE_PERMISSIONS,
    WIRE_PERMISSION_RESPOND,
    WIRE_RECEIPT,
    WIRE_EVENTS_SUBSCRIBE,
];

pub fn serves(wire: &str) -> bool {
    WIRES.contains(&wire)
}

pub fn descriptors() -> Result<Vec<ProtocolDescriptor>, IdentityError> {
    let versions_for = |wire: &str| -> &'static [u32] {
        match wire {
            WIRE_PROVIDERS | WIRE_CONVERSATIONS | WIRE_MESSAGES => &[1, 2, 3],
            WIRE_STATUS | WIRE_ENTER | WIRE_SUBMIT | WIRE_CANCEL | WIRE_EXIT => &[1, 2],
            WIRE_CHANGES
            | WIRE_PERMISSIONS
            | WIRE_PERMISSION_RESPOND
            | WIRE_RECEIPT
            | WIRE_EVENTS_SUBSCRIBE => &[1],
            _ => &[],
        }
    };
    WIRES
        .iter()
        .map(|&wire| {
            let contracts = versions_for(wire)
                .iter()
                .map(|&v| Ok(ContractDescriptor::new(ContractVersion::new(v)?, &[wire])))
                .collect::<Result<Vec<_>, IdentityError>>()?;
            ProtocolDescriptor::new(wire, OWNER, contracts)
        })
        .collect()
}
