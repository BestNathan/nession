//! Provider-owned versioned Protocol Units for `nession-agy` (#4873, #5239).
//!
//! ```text
//! protocol/
//!   status/v1              -> agy.status
//!   accounts/v1            -> agy.accounts
//!   conversations/v1       -> agy.conversations
//!   messages/v1            -> agy.messages
//!   transcripts/v1         -> agy.transcripts
//!   transcript_records/v1  -> agy.transcript-records
//!   transcript_record/v1   -> agy.transcript-record
//!   artifacts/v1           -> agy.artifacts
//!   artifact_read/v1       -> agy.artifact-read
//! ```

pub mod accounts;
pub mod artifact_read;
pub mod artifacts;
pub mod conversations;
pub mod messages;
pub mod status;
pub mod transcript_record;
pub mod transcript_records;
pub mod transcripts;

use nession_protocol::{ContractDescriptor, ContractVersion, IdentityError, ProtocolDescriptor};

/// This provider's identity in a manifest.
pub const OWNER: &str = "nession-agy";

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
        status::descriptor()?,
        accounts::descriptor()?,
        conversations::descriptor()?,
        messages::descriptor()?,
        transcripts::descriptor()?,
        transcript_records::descriptor()?,
        transcript_record::descriptor()?,
        artifacts::descriptor()?,
        artifact_read::descriptor()?,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptors_are_valid_and_wire_matches_protocol_id() {
        let descs = descriptors().expect("nession-agy descriptors are valid");
        assert_eq!(descs.len(), 9);
        for d in descs {
            assert_eq!(d.owner, OWNER);
            assert_eq!(d.contracts.len(), 1);
            assert_eq!(d.contracts[0].wire, vec![d.id.as_str().to_string()]);
        }
    }
}
