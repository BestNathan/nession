//! One versioned Server Protocol Unit (`server.agy-account.activate` v1, #5835).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::agy_account::v1::{
    ServerAgyAccountActivatePayload, ServerAgyAccountActivateResponsePayload,
    ServerAgyAccountErrorKind, WIRE_SERVER_AGY_ACCOUNT_ACTIVATE,
};

use super::agy_account::{agy_account_reply, parse_agy_account_payload};
use super::{AgentStatus, ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::agy_accounts::AgyAccountService;

impl ConnectionHandler {
    pub(super) async fn handle_client_agy_account_activate(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let fail = |kind: ServerAgyAccountErrorKind, message: String| {
            agy_account_reply(
                &msg.id,
                WIRE_SERVER_AGY_ACCOUNT_ACTIVATE,
                &ServerAgyAccountActivateResponsePayload {
                    success: false,
                    already_active: false,
                    restarted_idle_server: false,
                    account: None,
                    host_status: None,
                    conflict: None,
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
        let payload: ServerAgyAccountActivatePayload =
            match parse_agy_account_payload(&msg.id, WIRE_SERVER_AGY_ACCOUNT_ACTIVATE, msg.payload)
            {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        let row = match self
            .agy_accounts
            .resolve_target(payload.account_id.as_deref(), payload.alias.as_deref())
            .await
        {
            Ok(r) => r,
            Err(e) => return Ok(fail(e.kind, e.message)),
        };

        match self.agent_registry.get(&payload.agent_id).await {
            Some(a) if a.status == AgentStatus::Online => {}
            Some(_) => {
                return Ok(fail(
                    ServerAgyAccountErrorKind::AgentOffline,
                    format!("Agent `{}` is offline", payload.agent_id),
                ));
            }
            None => {
                return Ok(fail(
                    ServerAgyAccountErrorKind::NotFound,
                    format!("Agent `{}` not found", payload.agent_id),
                ));
            }
        }

        match self
            .ensure_server_agy_account_active_on_agent(&payload.agent_id, &row.alias)
            .await
        {
            Ok(Some(out)) => {
                let summary = AgyAccountService::to_summary(&row, true, vec![payload.agent_id]);
                Ok(agy_account_reply(
                    &msg.id,
                    WIRE_SERVER_AGY_ACCOUNT_ACTIVATE,
                    &ServerAgyAccountActivateResponsePayload {
                        success: true,
                        already_active: out.already_active,
                        restarted_idle_server: out.restarted_idle_server,
                        account: Some(summary),
                        host_status: out.host_status,
                        conflict: None,
                        error: None,
                        error_kind: None,
                    },
                ))
            }
            Ok(None) => Ok(fail(
                ServerAgyAccountErrorKind::NotFound,
                "AGY account not found in Server library".to_string(),
            )),
            Err(refusal) => Ok(agy_account_reply(
                &msg.id,
                WIRE_SERVER_AGY_ACCOUNT_ACTIVATE,
                &ServerAgyAccountActivateResponsePayload {
                    success: false,
                    already_active: false,
                    restarted_idle_server: false,
                    account: Some(AgyAccountService::to_summary(&row, false, Vec::new())),
                    host_status: refusal.host_status.clone(),
                    conflict: refusal.conflict.clone(),
                    error: Some(refusal.format_error()),
                    error_kind: Some(refusal.kind),
                },
            )),
        }
    }
}
