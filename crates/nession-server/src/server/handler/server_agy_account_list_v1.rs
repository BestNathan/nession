//! One versioned Server Protocol Unit (`server.agy-account.list` v1, #5835).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::agy_account::v1::{
    ServerAgyAccountErrorKind, ServerAgyAccountListPayload, ServerAgyAccountListResponsePayload,
    WIRE_SERVER_AGY_ACCOUNT_LIST,
};

use super::agy_account::{agy_account_reply, parse_agy_account_payload};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::agy_accounts::AgyAccountService;

impl ConnectionHandler {
    pub(super) async fn handle_client_agy_account_list(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        if !self.authenticated_client {
            return Ok(agy_account_reply(
                &msg.id,
                WIRE_SERVER_AGY_ACCOUNT_LIST,
                &ServerAgyAccountListResponsePayload {
                    success: false,
                    accounts: Vec::new(),
                    host_status: None,
                    error: Some("authentication required".to_string()),
                    error_kind: Some(ServerAgyAccountErrorKind::Unauthenticated),
                },
            ));
        }
        let payload: ServerAgyAccountListPayload =
            match parse_agy_account_payload(&msg.id, WIRE_SERVER_AGY_ACCOUNT_LIST, msg.payload) {
                Ok(p) => p,
                Err(reply) => return Ok(reply),
            };
        let rows = match self.agy_accounts.list_rows().await {
            Ok(r) => r,
            Err(e) => {
                return Ok(agy_account_reply(
                    &msg.id,
                    WIRE_SERVER_AGY_ACCOUNT_LIST,
                    &ServerAgyAccountListResponsePayload {
                        success: false,
                        accounts: Vec::new(),
                        host_status: None,
                        error: Some(e.message),
                        error_kind: Some(e.kind),
                    },
                ));
            }
        };

        let (usage, _) = self.collect_online_agy_usage(&rows).await;
        let host_status = match payload.agent_id.as_deref() {
            Some(agent_id) if !agent_id.trim().is_empty() => {
                self.query_refined_host_status(agent_id.trim(), &rows).await
            }
            _ => None,
        };

        let accounts = rows
            .iter()
            .map(|row| {
                let active_agents = usage.get(&row.account_id).cloned().unwrap_or_default();
                let in_use = !active_agents.is_empty();
                AgyAccountService::to_summary(row, in_use, active_agents)
            })
            .collect();

        Ok(agy_account_reply(
            &msg.id,
            WIRE_SERVER_AGY_ACCOUNT_LIST,
            &ServerAgyAccountListResponsePayload {
                success: true,
                accounts,
                host_status,
                error: None,
                error_kind: None,
            },
        ))
    }
}
