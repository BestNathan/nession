//! Provider-owned versioned Protocol Units for `nession-chrome` (#5307).
//!
//! ```text
//! protocol/
//!   list/v1        -> chrome.list
//!   status/v1      -> chrome.status
//!   create/v1      -> chrome.create
//!   start/v1       -> chrome.start
//!   stop/v1        -> chrome.stop
//!   delete/v1      -> chrome.delete
//!   disconnect/v1  -> chrome.disconnect
//! ```

pub mod create;
pub mod delete;
pub mod disconnect;
pub mod list;
pub mod start;
pub mod status;
pub mod stop;

use nession_protocol::{ContractDescriptor, ContractVersion, IdentityError, ProtocolDescriptor};

/// This provider's identity in a manifest.
pub const OWNER: &str = "nession-chrome";

/// Build a v1 descriptor where the wire message type equals the protocol id.
pub(crate) fn v1_descriptor(wire: &str) -> Result<ProtocolDescriptor, IdentityError> {
    ProtocolDescriptor::new(
        wire,
        OWNER,
        vec![ContractDescriptor::new(ContractVersion::V1, &[wire])],
    )
}

/// Every Protocol Unit this provider serves.
pub fn descriptors() -> Result<Vec<ProtocolDescriptor>, IdentityError> {
    Ok(vec![
        list::descriptor()?,
        status::descriptor()?,
        create::descriptor()?,
        start::descriptor()?,
        stop::descriptor()?,
        delete::descriptor()?,
        disconnect::descriptor()?,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptors_are_valid_and_wire_matches_protocol_id() {
        let descs = match descriptors() {
            Ok(d) => d,
            Err(e) => panic!("nession-chrome descriptors should be valid: {e}"),
        };
        assert_eq!(descs.len(), 7);
        for d in descs {
            assert_eq!(d.owner, OWNER);
            assert_eq!(d.contracts.len(), 1);
            assert_eq!(d.contracts[0].wire, vec![d.id.as_str().to_string()]);
        }
    }
}
