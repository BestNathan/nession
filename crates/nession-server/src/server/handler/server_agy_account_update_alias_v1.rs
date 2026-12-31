//! One versioned Server Protocol Unit (`server.agy-account.update-alias` v1, #5835).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::agy_account::v1::{
    ServerAgyAccountErrorKind, ServerAgyAccountUpdateAliasPayload,
    ServerAgyAccountUpdateAliasResponsePayload, WIRE_SERVER_AGY_ACCOUNT_UPDATE_ALIAS,
};

use super::agy_account::{agy_account_reply, parse_agy_account_payload};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::agy_accounts::AgyAccountService;

impl ConnectionHandler {
    pub(super) async fn handle_client_agy_account_update_alias(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(agy_account_reply(
                &msg.id,
                WIRE_SERVER_AGY_ACCOUNT_UPDATE_ALIAS,
                &ServerAgyAccountUpdateAliasResponsePayload {
                    success: false,
                    account: None,
                    error: Some("authentication required".to_string()),
                    error_kind: Some(ServerAgyAccountErrorKind::Unauthenticated),
                },
            ));
        }
        let payload: ServerAgyAccountUpdateAliasPayload = match parse_agy_account_payload(
            &msg.id,
            WIRE_SERVER_AGY_ACCOUNT_UPDATE_ALIAS,
            msg.payload,
        ) {
            Ok(p) => p,
            Err(reply) => return Ok(reply),
        };
        match self
            .agy_accounts
            .rename_alias(&payload.account_id, &payload.alias)
            .await
        {
            Ok(row) => Ok(agy_account_reply(
                &msg.id,
                WIRE_SERVER_AGY_ACCOUNT_UPDATE_ALIAS,
                &ServerAgyAccountUpdateAliasResponsePayload {
                    success: true,
                    account: Some(AgyAccountService::to_summary(&row, false, Vec::new())),
                    error: None,
                    error_kind: None,
                },
            )),
            Err(e) => Ok(agy_account_reply(
                &msg.id,
                WIRE_SERVER_AGY_ACCOUNT_UPDATE_ALIAS,
                &ServerAgyAccountUpdateAliasResponsePayload {
                    success: false,
                    account: None,
                    error: Some(e.message),
                    error_kind: Some(e.kind),
                },
            )),
        }
    }
}
