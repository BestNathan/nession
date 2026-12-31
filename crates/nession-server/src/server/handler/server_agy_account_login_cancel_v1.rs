//! One versioned Server Protocol Unit (`server.agy-account.login-cancel` v1, #5835).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::agy_account::v1::{
    AgentAgyAccountLoginCancelPayload, ServerAgyAccountErrorKind,
    ServerAgyAccountLoginCancelPayload, ServerAgyAccountLoginCancelResponsePayload,
    WIRE_AGENT_AGY_ACCOUNT_LOGIN_CANCEL, WIRE_SERVER_AGY_ACCOUNT_LOGIN_CANCEL,
};
use serde_json::json;

use super::agy_account::{agy_account_reply, parse_agy_account_payload, AGY_HOST_STATUS_TIMEOUT};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};

impl ConnectionHandler {
    pub(super) async fn handle_client_agy_account_login_cancel(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(agy_account_reply(
                &msg.id,
                WIRE_SERVER_AGY_ACCOUNT_LOGIN_CANCEL,
                &ServerAgyAccountLoginCancelResponsePayload {
                    success: false,
                    cancelled: false,
                    error: Some("authentication required".to_string()),
                    error_kind: Some(ServerAgyAccountErrorKind::Unauthenticated),
                },
            ));
        }
        let payload: ServerAgyAccountLoginCancelPayload = match parse_agy_account_payload(
            &msg.id,
            WIRE_SERVER_AGY_ACCOUNT_LOGIN_CANCEL,
            msg.payload,
        ) {
            Ok(p) => p,
            Err(reply) => return Ok(reply),
        };
        let removed = self.agy_accounts.login_flows().remove_any(&payload.flow_id);
        let cancelled = if let Some(flow) = removed {
            let req = AgentAgyAccountLoginCancelPayload {
                request_id: uuid::Uuid::new_v4().to_string(),
                flow_id: flow.flow_id,
            };
            let _ = self
                .agent_command_with_timeout(
                    &flow.agent_id,
                    WIRE_AGENT_AGY_ACCOUNT_LOGIN_CANCEL,
                    serde_json::to_value(req).unwrap_or_else(|_| json!({})),
                    AGY_HOST_STATUS_TIMEOUT,
                )
                .await;
            true
        } else {
            false
        };
        Ok(agy_account_reply(
            &msg.id,
            WIRE_SERVER_AGY_ACCOUNT_LOGIN_CANCEL,
            &ServerAgyAccountLoginCancelResponsePayload {
                success: true,
                cancelled,
                error: None,
                error_kind: None,
            },
        ))
    }
}
