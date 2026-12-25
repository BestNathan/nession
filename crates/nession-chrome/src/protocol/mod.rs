//! Provider-owned versioned Protocol Units for `nession-chrome` (#5307, #5309).

pub mod auth_decide;
pub mod auth_request;
pub mod auth_revoke;
pub mod auth_status;
pub mod back;
pub mod click;
pub mod create;
pub mod delete;
pub mod disconnect;
pub mod events;
pub mod forward;
pub mod lease_acquire;
pub mod lease_release;
pub mod list;
pub mod navigate;
pub mod press;
pub mod reload;
pub mod screenshot;
pub mod scroll;
pub mod snapshot;
pub mod start;
pub mod status;
pub mod stop;
pub mod tab_activate;
pub mod tab_close;
pub mod tab_open;
pub mod tabs;
pub mod type_text;
pub mod view_frame;
pub mod view_subscribe;
pub mod view_unsubscribe;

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
        tabs::descriptor()?,
        tab_open::descriptor()?,
        tab_close::descriptor()?,
        tab_activate::descriptor()?,
        navigate::descriptor()?,
        reload::descriptor()?,
        back::descriptor()?,
        forward::descriptor()?,
        snapshot::descriptor()?,
        screenshot::descriptor()?,
        click::descriptor()?,
        type_text::descriptor()?,
        press::descriptor()?,
        scroll::descriptor()?,
        lease_acquire::descriptor()?,
        lease_release::descriptor()?,
        view_subscribe::descriptor()?,
        view_unsubscribe::descriptor()?,
        view_frame::descriptor()?,
        events::descriptor()?,
        auth_status::descriptor()?,
        auth_request::descriptor()?,
        auth_decide::descriptor()?,
        auth_revoke::descriptor()?,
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
        assert_eq!(descs.len(), 31);
        for d in descs {
            assert_eq!(d.owner, OWNER);
            assert_eq!(d.contracts.len(), 1);
            assert_eq!(d.contracts[0].wire, vec![d.id.as_str().to_string()]);
        }
    }
}
