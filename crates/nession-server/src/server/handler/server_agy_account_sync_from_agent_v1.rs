//! One versioned Server Protocol Unit (`server.agy-account.sync-from-agent` v1, #5835).
//! Route identity, version and execution policy are owned by routes.rs.

use nession_protocol::contracts::agy_account::v1::{
    AgentAgyAccountExportHostBundlePayload, HostAgyAccountStatus, ServerAgyAccountErrorKind,
    ServerAgyAccountSyncFromAgentPayload, ServerAgyAccountSyncFromAgentResponsePayload,
    WIRE_AGENT_AGY_ACCOUNT_ACTIVATE, WIRE_AGENT_AGY_ACCOUNT_EXPORT_HOST_BUNDLE,
    WIRE_SERVER_AGY_ACCOUNT_SYNC_FROM_AGENT,
};
use serde_json::json;

use super::agy_account::{
    agent_supports_wire, agy_account_reply, parse_agy_account_payload, AGY_EXPORT_TIMEOUT,
    AGY_HOST_STATUS_TIMEOUT,
};
use super::{AgentStatus, ConnectionHandler, HandlerAction, ProtocolMessage};
use crate::agy_accounts::activation::build_activate_request_json;
use crate::agy_accounts::{AgyAccountService, OpaqueAgyTokenBundle};

impl ConnectionHandler {
    pub(super) async fn handle_client_agy_account_sync_from_agent(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let fail = |kind: ServerAgyAccountErrorKind, message: String| {
            agy_account_reply(
                &msg.id,
                WIRE_SERVER_AGY_ACCOUNT_SYNC_FROM_AGENT,
                &ServerAgyAccountSyncFromAgentResponsePayload {
                    success: false,
                    account: None,
                    host_status: None,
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
        let payload: ServerAgyAccountSyncFromAgentPayload = match parse_agy_account_payload(
            &msg.id,
            WIRE_SERVER_AGY_ACCOUNT_SYNC_FROM_AGENT,
            msg.payload,
        ) {
            Ok(p) => p,
            Err(reply) => return Ok(reply),
        };
        if !payload.explicit_consent {
            return Ok(fail(
                ServerAgyAccountErrorKind::ConsentRequired,
                "explicit user consent is required to sync host AGY credentials into the Server library".to_string(),
            ));
        }
        let alias = match AgyAccountService::validate_alias(&payload.alias) {
            Ok(a) => a,
            Err(e) => return Ok(fail(e.kind, e.message)),
        };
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
        if !agent_supports_wire(&agent, WIRE_AGENT_AGY_ACCOUNT_EXPORT_HOST_BUNDLE) {
            return Ok(fail(
                ServerAgyAccountErrorKind::Unavailable,
                format!(
                    "Agent `{}` does not advertise `{WIRE_AGENT_AGY_ACCOUNT_EXPORT_HOST_BUNDLE}` v1",
                    payload.agent_id
                ),
            ));
        }

        let req = AgentAgyAccountExportHostBundlePayload {
            request_id: uuid::Uuid::new_v4().to_string(),
        };
        let resp = match self
            .agent_command_with_timeout(
                &payload.agent_id,
                WIRE_AGENT_AGY_ACCOUNT_EXPORT_HOST_BUNDLE,
                serde_json::to_value(req).unwrap_or_else(|_| json!({})),
                AGY_EXPORT_TIMEOUT,
            )
            .await
        {
            Ok(v) => v,
            Err(err) => {
                return Ok(fail(
                    ServerAgyAccountErrorKind::Unavailable,
                    format!("failed to export host AGY bundle from Agent: {err}"),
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
                .unwrap_or(ServerAgyAccountErrorKind::HostNotSignedIn);
            let message = resp
                .get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("failed to export host AGY bundle")
                .to_string();
            return Ok(fail(kind, message));
        }
        let Some(unified_token_b64) = resp
            .get("unified_token_b64")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
        else {
            return Ok(fail(
                ServerAgyAccountErrorKind::Internal,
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
            unified_token_b64: unified_token_b64.clone(),
            unified_session_b64: unified_session_b64.clone(),
        };
        let saved = match payload.overwrite_account_id.as_deref() {
            Some(existing_id) => {
                self.agy_accounts
                    .update_bundle(existing_id, display_identity, cli_version, &bundle)
                    .await
            }
            None => {
                self.agy_accounts
                    .create_account(&alias, display_identity, cli_version, &bundle)
                    .await
            }
        };
        let row = match saved {
            Ok(r) => r,
            Err(e) => return Ok(fail(e.kind, e.message)),
        };

        // Best-effort record_sync_only metadata update so host status immediately flips to `synced`.
        let mut host_status = None;
        if agent_supports_wire(&agent, WIRE_AGENT_AGY_ACCOUNT_ACTIVATE) {
            let sync_req = build_activate_request_json(
                &row.account_id,
                &row.alias,
                row.bundle_generation,
                row.display_identity.as_deref(),
                &unified_token_b64,
                unified_session_b64.as_deref(),
                true,
            );
            if let Ok(sync_resp) = self
                .agent_command_with_timeout(
                    &payload.agent_id,
                    WIRE_AGENT_AGY_ACCOUNT_ACTIVATE,
                    sync_req,
                    AGY_HOST_STATUS_TIMEOUT,
                )
                .await
            {
                host_status = sync_resp
                    .get("host_status")
                    .cloned()
                    .and_then(|v| serde_json::from_value::<HostAgyAccountStatus>(v).ok());
            }
        }

        let summary = AgyAccountService::to_summary(&row, true, vec![payload.agent_id]);
        Ok(agy_account_reply(
            &msg.id,
            WIRE_SERVER_AGY_ACCOUNT_SYNC_FROM_AGENT,
            &ServerAgyAccountSyncFromAgentResponsePayload {
                success: true,
                account: Some(summary),
                host_status,
                error: None,
                error_kind: None,
            },
        ))
    }
}
