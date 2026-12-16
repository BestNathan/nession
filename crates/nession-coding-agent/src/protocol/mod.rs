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

use nession_protocol::{ContractDescriptor, ContractVersion, IdentityError, ProtocolDescriptor};

pub const OWNER: &str = "nession-coding-agent";

const WIRES: &[&str] = &[
    providers::v1::WIRE,
    status::v1::WIRE,
    enter::v1::WIRE,
    submit::v1::WIRE,
    cancel::v1::WIRE,
    exit::v1::WIRE,
    conversations::v1::WIRE,
    messages::v1::WIRE,
];

pub fn serves(wire: &str) -> bool {
    WIRES.contains(&wire)
}

pub fn descriptors() -> Result<Vec<ProtocolDescriptor>, IdentityError> {
    WIRES
        .iter()
        .map(|&wire| {
            let mut contracts = vec![ContractDescriptor::new(ContractVersion::V1, &[wire])];
            if matches!(
                wire,
                providers::v1::WIRE | conversations::v1::WIRE | messages::v1::WIRE
            ) {
                contracts.push(ContractDescriptor::new(ContractVersion::new(2)?, &[wire]));
            }
            ProtocolDescriptor::new(wire, OWNER, contracts)
        })
        .collect()
}
