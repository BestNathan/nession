pub mod v1;

use nession_protocol::{IdentityError, ProtocolDescriptor};

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    crate::protocol::v1_descriptor(v1::WIRE)
}
