//! One versioned Server Protocol Unit (`server.agy-account.login-start` v1, #5835).
//! Route identity, version and execution policy are owned by routes.rs.

use chrono::Utc;
use nession_protocol::contracts::agy_account::v1::{
    AgentAgyAccountLoginStartPayload, ServerAgyAccountErrorKind, ServerAgyAccountLoginStartPayload,
    ServerAgyAccountLoginStartResponsePayload, WIRE_AGENT_AGY_ACCOUNT_LOGIN_START,
    WIRE_SERVER_AGY_ACCOUNT_LOGIN_START,
};
use serde_json::json;

use super::agy_account::{
    agent_supports_wire, agy_account_reply, parse_agy_account_payload, AGY_LOGIN_COMMAND_TIMEOUT,
};
use super::{AgentStatus, ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::agy_accounts::{AgyAccountService, AgyLoginFlowRecord};

impl ConnectionHandler {
    pub(super) async fn handle_client_agy_account_login_start(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let fail = |kind: ServerAgyAccountErrorKind, message: String| {
            agy_account_reply(
                &msg.id,
                WIRE_SERVER_AGY_ACCOUNT_LOGIN_START,
                &ServerAgyAccountLoginStartResponsePayload {
                    success: false,
                    flow_id: None,
                    oauth_url: None,
                    expires_at: None,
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
        let payload: ServerAgyAccountLoginStartPayload = match parse_agy_account_payload(
            &msg.id,
            WIRE_SERVER_AGY_ACCOUNT_LOGIN_START,
            msg.payload,
        ) {
            Ok(p) => p,
            Err(reply) => return Ok(reply),
        };
        let alias = match AgyAccountService::validate_alias(&payload.alias) {
            Ok(a) => a,
            Err(e) => return Ok(fail(e.kind, e.message)),
        };

        if let Some(ref reauth_id) = payload.reauth_account_id {
            match self.agy_accounts.get_by_id(reauth_id).await {
                Ok(Some(_)) => {}
                Ok(None) => {
                    return Ok(fail(
                        ServerAgyAccountErrorKind::NotFound,
                        "account specified for re-authentication was not found".to_string(),
                    ));
                }
                Err(e) => return Ok(fail(e.kind, e.message)),
            }
        } else if let Ok(Some(_)) = self.agy_accounts.get_by_alias(&alias).await {
            return Ok(fail(
                ServerAgyAccountErrorKind::AliasConflict,
                format!("alias `{alias}` already exists; use Re-auth to refresh it"),
            ));
        }

        let agent = match self.agent_registry.get(&payload.agent_id).await {
            Some(a) if a.status == AgentStatus::Online => a,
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
        };
        if !agent_supports_wire(&agent, WIRE_AGENT_AGY_ACCOUNT_LOGIN_START) {
            return Ok(fail(
                ServerAgyAccountErrorKind::Unavailable,
                format!(
                    "Agent `{}` does not advertise `{WIRE_AGENT_AGY_ACCOUNT_LOGIN_START}` v1",
                    payload.agent_id
                ),
            ));
        }

        let now_ms = Utc::now().timestamp_millis();
        if let Err(err) =
            self.agy_accounts
                .login_flows()
                .check_single_flight(&payload.agent_id, &alias, now_ms)
        {
            return Ok(fail(ServerAgyAccountErrorKind::LoginInProgress, err));
        }

        let flow_id = format!("agy-login-{}", uuid::Uuid::new_v4());
        let ttl_secs =
            u64::try_from((self.agy_accounts.login_flows().ttl_ms() / 1000).max(5)).unwrap_or(300);
        let req = AgentAgyAccountLoginStartPayload {
            request_id: uuid::Uuid::new_v4().to_string(),
            flow_id: flow_id.clone(),
            ttl_secs: Some(ttl_secs),
        };
        let resp = match self
            .agent_command_with_timeout(
                &payload.agent_id,
                WIRE_AGENT_AGY_ACCOUNT_LOGIN_START,
                serde_json::to_value(req).unwrap_or_else(|_| json!({})),
                AGY_LOGIN_COMMAND_TIMEOUT,
            )
            .await
        {
            Ok(v) => v,
            Err(err) => {
                return Ok(fail(
                    ServerAgyAccountErrorKind::LoginFailed,
                    format!("failed to start managed AGY login on Agent: {err}"),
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
                .unwrap_or("Agent failed to start managed AGY login")
                .to_string();
            return Ok(fail(kind, message));
        }

        let Some(oauth_url) = resp
            .get("oauth_url")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
        else {
            return Ok(fail(
                ServerAgyAccountErrorKind::LoginFailed,
                "Agent did not return an OAuth URL".to_string(),
            ));
        };

        let created_at_ms = Utc::now().timestamp_millis();
        let expires_at_ms = created_at_ms.saturating_add(self.agy_accounts.login_flows().ttl_ms());
        let record = AgyLoginFlowRecord {
            flow_id: flow_id.clone(),
            agent_id: payload.agent_id,
            alias,
            reauth_account_id: payload.reauth_account_id,
            oauth_url: oauth_url.clone(),
            created_at_ms,
            expires_at_ms,
        };
        let expires_at = resp
            .get("expires_at")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| record.expires_at_iso());

        if let Err(err) = self
            .agy_accounts
            .login_flows()
            .insert(record, created_at_ms)
        {
            return Ok(fail(ServerAgyAccountErrorKind::LoginInProgress, err));
        }

        Ok(agy_account_reply(
            &msg.id,
            WIRE_SERVER_AGY_ACCOUNT_LOGIN_START,
            &ServerAgyAccountLoginStartResponsePayload {
                success: true,
                flow_id: Some(flow_id),
                oauth_url: Some(oauth_url),
                expires_at: Some(expires_at),
                error: None,
                error_kind: None,
            },
        ))
    }
}
