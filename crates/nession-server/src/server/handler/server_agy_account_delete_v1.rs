//! One versioned Server Protocol Unit (`server.agy-account.delete` v1, #5835).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::agy_account::v1::{
    ServerAgyAccountDeletePayload, ServerAgyAccountDeleteResponsePayload,
    ServerAgyAccountErrorKind, WIRE_SERVER_AGY_ACCOUNT_DELETE,
};

use super::agy_account::{agy_account_reply, parse_agy_account_payload};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};

impl ConnectionHandler {
    pub(super) async fn handle_client_agy_account_delete(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let fail = |kind: ServerAgyAccountErrorKind, message: String| {
            agy_account_reply(
                &msg.id,
                WIRE_SERVER_AGY_ACCOUNT_DELETE,
                &ServerAgyAccountDeleteResponsePayload {
                    success: false,
                    deleted: false,
                    error: Some(message),
                    error_kind: Some(kind),
                },
            )
        };
        if !self.authenticated_client {
            return Ok(fail(
                ServerAgyAccountErrorKind::Unauthenticated,
                "authentication required".to_string(),
            ));
        }
        let payload: ServerAgyAccountDeletePayload =
            match parse_agy_account_payload(&msg.id, WIRE_SERVER_AGY_ACCOUNT_DELETE, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        let rows = match self.agy_accounts.list_rows().await {
            Ok(r) => r,
            Err(e) => return Ok(fail(e.kind, e.message)),
        };
        let Some(target) = rows.iter().find(|r| r.account_id == payload.account_id) else {
            return Ok(fail(
                ServerAgyAccountErrorKind::NotFound,
                "AGY account not found in Server library".to_string(),
            ));
        };
        let (usage, _) = self.collect_online_agy_usage(&rows).await;
        if let Some(agents) = usage.get(&target.account_id) {
            if !agents.is_empty() {
                return Ok(fail(
                    ServerAgyAccountErrorKind::AgyAccountInUse,
                    format!(
                        "agy_account_in_use: account `{}` is active on Agent(s): {}",
                        target.alias,
                        agents.join(", ")
                    ),
                ));
            }
        }
        match self.agy_accounts.delete_account(&target.account_id).await {
            Ok(deleted) => Ok(agy_account_reply(
                &msg.id,
                WIRE_SERVER_AGY_ACCOUNT_DELETE,
                &ServerAgyAccountDeleteResponsePayload {
                    success: deleted,
                    deleted,
                    error: if deleted {
                        None
                    } else {
                        Some("AGY account not found".to_string())
                    },
                    error_kind: if deleted {
                        None
                    } else {
                        Some(ServerAgyAccountErrorKind::NotFound)
                    },
                },
            )),
            Err(e) => Ok(fail(e.kind, e.message)),
        }
    }
}
