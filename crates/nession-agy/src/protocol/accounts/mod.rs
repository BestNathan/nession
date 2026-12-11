pub mod v1;

use nession_protocol::{IdentityError, ProtocolDescriptor};

use crate::protocol::v1_descriptor;

pub fn descriptor() -> Result<ProtocolDescriptor, IdentityError> {
    v1_descriptor(v1::WIRE)
}
