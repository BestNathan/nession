//! One versioned Server Protocol Unit.
//! Route identity, version and execution policy are owned by routes.rs.

use super::image::{
    image_error_reply, image_library_entry_reply, image_unauthenticated_reply, parse_image_payload,
};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::image::v1::ImageLibraryGetPayload;

const WIRE: &str = "server.image.library.get";

impl ConnectionHandler {
    /// `server.image.library.get` — inspect one image from the canonical Server Catalog Library (#5791).
    pub(super) async fn handle_client_image_library_get(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(image_unauthenticated_reply(&msg.id, WIRE));
        }
        let payload: ImageLibraryGetPayload = match parse_image_payload(&msg.id, WIRE, msg.payload)
        {
            Ok(payload) => payload,
            Err(reply) => return Ok(reply),
        };
        match self
            .image_manager
            .library_get(&payload.reference, payload.repository.as_deref())
            .await
        {
            Ok(entry) => Ok(image_library_entry_reply(&msg.id, WIRE, &entry)),
            Err(error) => Ok(image_error_reply(
                &msg.id,
                WIRE,
                error.kind(),
                error.message(),
            )),
        }
    }
}
