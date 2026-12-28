//! One versioned Server Protocol Unit (`server.mcp-config.share-resync` v1, #3251).

use super::{reply_json, ConnectionHandler, Duration, HandlerAction, ProtocolMessage};
use nession_protocol::contracts::mcp_config::v1::{
    McpConfigError, McpConfigErrorKind, McpConfigMutationResponse, McpConfigShareResyncRequest,
    WIRE_AGENT_MCP_CONFIG_SHARE_RESYNC, WIRE_SERVER_MCP_CONFIG_SHARE_RESYNC,
};

const TIMEOUT: Duration = Duration::from_secs(15);

impl ConnectionHandler {
    pub(super) async fn handle_client_mcp_config_share_resync(
        &mut self,
        msg: ProtocolMessage<serde_json::Value>,
    ) -> anyhow::Result<HandlerAction> {
        let id = msg.id.clone();
        let raw_sid = msg
            .payload
            .get("session_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let raw_iid = msg
            .payload
            .get("expected_instance_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let refuse = |kind: McpConfigErrorKind, text: String| {
            reply_json(
                &id,
                WIRE_SERVER_MCP_CONFIG_SHARE_RESYNC,
                serde_json::to_value(McpConfigMutationResponse {
                    session_id: raw_sid.clone(),
                    instance_id: raw_iid.clone(),
                    ok: false,
                    detail: None,
                    message: None,
                    error: Some(McpConfigError::new(kind, text)),
                })
                .unwrap_or_default(),
            )
        };
        let Ok(req) = serde_json::from_value::<McpConfigShareResyncRequest>(msg.payload) else {
            return Ok(refuse(
                McpConfigErrorKind::InvalidRequest,
                "Invalid mcp-config.share-resync request".to_string(),
            ));
        };
        let agent_id = match self
            .authorize_ai_session_incarnation(
                &req.session_id,
                &req.expected_instance_id,
                WIRE_AGENT_MCP_CONFIG_SHARE_RESYNC,
            )
            .await
        {
            Ok(a) => a,
            Err((code, text)) => {
                let kind = match code {
                    "not_found" => McpConfigErrorKind::SessionNotFound,
                    "incarnation_mismatch" => McpConfigErrorKind::IncarnationMismatch,
                    "offline" => McpConfigErrorKind::AgentOffline,
                    "unsupported" => McpConfigErrorKind::AdapterUnsupported,
                    _ => McpConfigErrorKind::ContextUnavailable,
                };
                return Ok(refuse(kind, text));
            }
        };
        let payload = serde_json::to_value(&req).unwrap_or_default();
        match self
            .agent_command_with_timeout(
                &agent_id,
                WIRE_AGENT_MCP_CONFIG_SHARE_RESYNC,
                payload,
                TIMEOUT,
            )
            .await
        {
            Ok(resp) => Ok(reply_json(&id, WIRE_SERVER_MCP_CONFIG_SHARE_RESYNC, resp)),
            Err(err) => Ok(refuse(McpConfigErrorKind::Timeout, err)),
        }
    }
}
