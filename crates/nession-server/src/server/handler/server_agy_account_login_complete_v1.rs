//! One versioned Server Protocol Unit (`server.agy-account.login-complete` v1, #5835).
//! Route identity, version and execution policy are owned by routes.rs.

use chrono::Utc;
use nession_protocol::contracts::agy_account::v1::{
    AgentAgyAccountLoginCompletePayload, ServerAgyAccountErrorKind,
    ServerAgyAccountLoginCompletePayload, ServerAgyAccountLoginCompleteResponsePayload,
    WIRE_AGENT_AGY_ACCOUNT_LOGIN_COMPLETE, WIRE_SERVER_AGY_ACCOUNT_LOGIN_COMPLETE,
};
use serde_json::json;

use super::agy_account::{agy_account_reply, parse_agy_account_payload, AGY_LOGIN_COMMAND_TIMEOUT};
use super::{ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::agy_accounts::{AgyAccountService, OpaqueAgyTokenBundle};

impl ConnectionHandler {
    pub(super) async fn handle_client_agy_account_login_complete(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let fail = |kind: ServerAgyAccountErrorKind, message: String| {
            agy_account_reply(
                &msg.id,
                WIRE_SERVER_AGY_ACCOUNT_LOGIN_COMPLETE,
                &ServerAgyAccountLoginCompleteResponsePayload {
                    success: false,
                    account: None,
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
        let payload: ServerAgyAccountLoginCompletePayload = match parse_agy_account_payload(
            &msg.id,
            WIRE_SERVER_AGY_ACCOUNT_LOGIN_COMPLETE,
            msg.payload,
        ) {
            Ok(p) => p,
            Err(reply) => return Ok(reply),
        };
        let now_ms = Utc::now().timestamp_millis();
        let Some(flow) = self
            .agy_accounts
            .login_flows()
            .take(&payload.flow_id, now_ms)
        else {
            return Ok(fail(
                ServerAgyAccountErrorKind::LoginExpired,
                "managed AGY login flow was not found or expired".to_string(),
            ));
        };

        let req = AgentAgyAccountLoginCompletePayload {
            request_id: uuid::Uuid::new_v4().to_string(),
            flow_id: flow.flow_id.clone(),
            code_or_callback_url: payload.code_or_callback_url,
        };
        let resp = match self
            .agent_command_with_timeout(
                &flow.agent_id,
                WIRE_AGENT_AGY_ACCOUNT_LOGIN_COMPLETE,
                serde_json::to_value(req).unwrap_or_else(|_| json!({})),
                AGY_LOGIN_COMMAND_TIMEOUT,
            )
            .await
        {
            Ok(v) => v,
            Err(err) => {
                return Ok(fail(
                    ServerAgyAccountErrorKind::LoginFailed,
                    format!("failed to complete managed AGY login on Agent: {err}"),
                ));
            }
        };

        if !resp
            .get("success")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            let kind = resp
                .get("error_kind")
                .cloned()
                .and_then(|v| serde_json::from_value::<ServerAgyAccountErrorKind>(v).ok())
                .unwrap_or(ServerAgyAccountErrorKind::LoginFailed);
            let message = resp
                .get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("Agent failed to complete managed AGY login")
                .to_string();
            return Ok(fail(kind, message));
        }

        let Some(unified_token_b64) = resp
            .get("unified_token_b64")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
        else {
            return Ok(fail(
                ServerAgyAccountErrorKind::LoginFailed,
                "Agent did not return a native token bundle".to_string(),
            ));
        };
        let unified_session_b64 = resp
            .get("unified_session_b64")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let display_identity = resp
            .get("display_identity")
            .and_then(serde_json::Value::as_str);
        let cli_version = resp.get("cli_version").and_then(serde_json::Value::as_str);

        let bundle = OpaqueAgyTokenBundle {
            unified_token_b64,
            unified_session_b64,
        };
        let saved = match flow.reauth_account_id.as_deref() {
            Some(reauth_id) => {
                self.agy_accounts
                    .update_bundle(reauth_id, display_identity, cli_version, &bundle)
                    .await
            }
            None => {
                self.agy_accounts
                    .create_account(&flow.alias, display_identity, cli_version, &bundle)
                    .await
            }
        };
        match saved {
            Ok(row) => Ok(agy_account_reply(
                &msg.id,
                WIRE_SERVER_AGY_ACCOUNT_LOGIN_COMPLETE,
                &ServerAgyAccountLoginCompleteResponsePayload {
                    success: true,
                    account: Some(AgyAccountService::to_summary(&row, false, Vec::new())),
                    error: None,
                    error_kind: None,
                },
            )),
            Err(e) => Ok(fail(e.kind, e.message)),
        }
    }
}
